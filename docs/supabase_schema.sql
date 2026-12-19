-- ═══════════════════════════════════════════════════════════════════════════
--  Terrapolis — акаунти, друзі, Rich Presence, спільні збірки й адмін-панель проєктів (Supabase)
--
--  Виконай увесь файл у Supabase → SQL Editor (можна запускати повторно: скрипт
--  ідемпотентний; таблиці зі старою структурою переносяться в схему
--  tp_legacy_<дата_час>, а не видаляються). Лаунчер ходить у базу лише з publishable (anon) ключем, тому:
--    • RLS увімкнено на всіх таблицях і БЕЗ політик, а права anon/authenticated
--      на таблиці відкликано — напряму (REST /rest/v1/<table>) нічого не прочитати
--      й не змінити, зокрема token_hash;
--    • уся робота йде через RPC-функції SECURITY DEFINER, кожна з яких перевіряє
--      пару (user_id, account_token): у базі зберігається лише SHA-256 токена,
--      і жодна функція не повертає token_hash;
--    • запис у Storage дозволений лише за короткоживучим «квитком»
--      (upload_tickets), який видає publish_pack / unpublish_pack. Квиток на старий
--      архів (його шлях могли бачити друзі) дає лише видалення, не запис.
--  Архіви збірок лежать у публічному бакеті `shared-packs` за шляхом
--  `<user_id>/<object_key>.zip`, де object_key — секретний випадковий UUID
--  (не дорівнює публічному id збірки й змінюється з кожною публікацією).
--  Шлях видає лише get_pack_download після перевірки дружби й доступу, а лаунчер
--  друга додатково звіряє SHA-256 архіву із записом власника.
-- ═══════════════════════════════════════════════════════════════════════════

create extension if not exists pgcrypto with schema extensions;

-- ───────────────────────────── підготовка бази ─────────────────────────────
-- Якщо в public уже лежать таблиці з такими самими назвами, але іншою структурою
-- (наприклад, з попередньої схеми: friendships.requester_id замість requester),
-- `create table if not exists` їх пропустив би, і скрипт упав би далі. Тому старі
-- таблиці не видаляються, а переносяться в окрему схему tp_legacy_<дата_час>
-- (не відкрита для REST API): дані лишаються, а public звільняється для v0.4.1.
do $$
declare
  v_expected constant jsonb := '{
    "users":          {"id":"uuid","username":"text","token_hash":"text","created_at":"timestamptz","last_seen":"timestamptz"},
    "presence":       {"user_id":"uuid","status":"text","character":"text","pack_name":"text","pack_type":"text",
                       "instance_id":"text","project_code":"text","project_name":"text","shared_pack_id":"uuid",
                       "started_at":"timestamptz","updated_at":"timestamptz"},
    "friendships":    {"id":"uuid","requester":"uuid","addressee":"uuid","status":"text","created_at":"timestamptz"},
    "shared_packs":   {"id":"uuid","owner":"uuid","local_id":"text","object_key":"uuid","name":"text","visibility":"text",
                       "minecraft_version":"text","loader":"text","loader_version":"text","size_bytes":"int8",
                       "sha256":"text","ready":"bool","updated_at":"timestamptz"},
    "pack_requests":  {"id":"uuid","pack_id":"uuid","requester":"uuid","status":"text","created_at":"timestamptz"},
    "upload_tickets": {"path":"text","owner":"uuid","expires_at":"timestamptz"}
  }';
  v_table  text;
  v_cols   jsonb;
  v_col    text;
  v_type   text;
  v_legacy boolean := false;
  v_schema text := 'tp_legacy_' || to_char(clock_timestamp(), 'YYYYMMDD_HH24MISS');
begin
  for v_table, v_cols in select key, value from jsonb_each(v_expected) loop
    continue when to_regclass('public.' || v_table) is null;
    for v_col, v_type in select key, value #>> '{}' from jsonb_each(v_cols) loop
      if not exists (
        select 1 from information_schema.columns c
        where c.table_schema = 'public' and c.table_name = v_table
          and c.column_name = v_col and c.udt_name = v_type
      ) then
        raise notice 'Terrapolis: public.% has no column "%" of type %', v_table, v_col, v_type;
        v_legacy := true;
      end if;
    end loop;
  end loop;

  -- Таблиці пов'язані зовнішніми ключами, тож переносимо весь набір разом.
  if v_legacy then
    execute format('create schema %I', v_schema);
    execute format('revoke all on schema %I from public, anon, authenticated', v_schema);
    foreach v_table in array array['project_members', 'project_settings', 'user_characters', 'upload_tickets', 'pack_requests', 'shared_packs',
                                   'friendships', 'presence', 'users'] loop
      if to_regclass('public.' || v_table) is not null then
        execute format('alter table public.%I set schema %I', v_table, v_schema);
        raise notice 'Terrapolis: old public.% moved to %.%', v_table, v_schema, v_table;
      end if;
    end loop;
  end if;
end;
$$;

-- Старі версії RPC з тими самими назвами, але іншими параметрами чи типом результату
-- ламають `create or replace function` (і створюють неоднозначні перевантаження
-- для PostgREST). Видаляємо всі варіанти — нижче вони створюються наново разом із
-- правами й політиками Storage, що на них посилаються.
do $$
declare
  r record;
begin
  for r in
    select p.proname, pg_get_function_identity_arguments(p.oid) as args
    from pg_proc p join pg_namespace n on n.oid = p.pronamespace
    where n.nspname = 'public'
      and p.proname in ('tp_auth', 'tp_are_friends', 'tp_clean', 'can_upload_pack', 'can_manage_pack',
                        'register_account', 'sign_out', 'rotate_token', 'update_presence', 'social_snapshot',
                        'search_users', 'send_friend_request', 'respond_friend_request',
                        'remove_friend', 'publish_pack', 'finish_pack_upload', 'unpublish_pack',
                        'request_pack_access', 'respond_pack_request', 'get_pack_download',
                        'account_info', 'rename_account', 'delete_account_prepare', 'delete_account',
                        'tp_lock', 'tp_rate_check', 'tp_rate_hit', 'tp_client_key', 'tp_friend_count',
                        'tp_character_slot', 'tp_project_code', 'tp_pack_list', 'tp_project_admin',
                        'sync_project_membership', 'admin_get_project_panel', 'admin_set_project_defaults',
                        'admin_set_member_packs', 'admin_set_member_role')
  loop
    execute format('drop function public.%I(%s) cascade', r.proname, r.args);
  end loop;
end;
$$;

-- Сторонні політики на бакет shared-packs (наприклад, «дозволити всім завантажувати»)
-- обійшли б квитки: політики в Postgres об'єднуються через OR. Лишаємо лише свої.
do $$
declare
  r record;
begin
  for r in
    select policyname from pg_policies
    where schemaname = 'storage' and tablename = 'objects'
      and policyname not like 'tp\_shared\_packs\_%'
      and (coalesce(qual, '') || ' ' || coalesce(with_check, '')) like '%shared-packs%'
  loop
    execute format('drop policy %I on storage.objects', r.policyname);
    raise notice 'Terrapolis: removed foreign storage policy "%" on shared-packs', r.policyname;
  end loop;
  -- Політика без умови на bucket_id діє на ВСІ бакети, зокрема й на shared-packs. Вона може
  -- належати іншому застосунку в цьому ж проєкті, тож не видаляємо, а лише попереджаємо.
  for r in
    select policyname from pg_policies
    where schemaname = 'storage' and tablename = 'objects'
      and policyname not like 'tp\_shared\_packs\_%'
      and (coalesce(qual, '') || ' ' || coalesce(with_check, '')) not like '%bucket_id%'
  loop
    raise warning 'Terrapolis: storage policy "%" has no bucket_id condition and also applies to shared-packs — review it', r.policyname;
  end loop;
end;
$$;

-- ───────────────────────────── таблиці ─────────────────────────────

create table if not exists public.users (
  id          uuid primary key default gen_random_uuid(),
  username    text not null check (username ~ '^[a-z0-9_]{3,20}$'),
  token_hash  text not null check (token_hash ~ '^[0-9a-f]{64}$'),
  created_at  timestamptz not null default now(),
  last_seen   timestamptz not null default now()
);
-- Унікальність без урахування регістру: «User» і «user» — одне ім'я.
create unique index if not exists users_username_lower on public.users (lower(username));

-- v0.4.3: @username зберігається лише в нижньому регістрі. Наявні «SteveUA» стають «steveua»
-- (унікальний індекс по lower(username) гарантує, що конфліктів немає). id і token_hash не
-- змінюються, тож гравці лишаються в акаунтах — виходити й входити заново не потрібно.
update public.users set username = lower(username) where username <> lower(username);
alter table public.users drop constraint if exists users_username_check;
alter table public.users add constraint users_username_check check (username ~ '^[a-z0-9_]{3,20}$');

create table if not exists public.presence (
  user_id         uuid primary key references public.users (id) on delete cascade,
  status          text not null default 'offline' check (status in ('online', 'playing', 'offline')),
  character       text not null default '',
  pack_name       text not null default '',
  pack_type       text not null default ''
                  check (pack_type in ('', 'project', 'custom_private', 'custom_public', 'custom_request')),
  instance_id     text not null default '',
  project_code    text not null default '',
  project_name    text not null default '',
  shared_pack_id  uuid,
  started_at      timestamptz,
  updated_at      timestamptz not null default now()
);

create table if not exists public.friendships (
  id          uuid primary key default gen_random_uuid(),
  requester   uuid not null references public.users (id) on delete cascade,
  addressee   uuid not null references public.users (id) on delete cascade,
  status      text not null default 'pending' check (status in ('pending', 'accepted')),
  created_at  timestamptz not null default now(),
  check (requester <> addressee)
);
create unique index if not exists friendships_pair
  on public.friendships (least(requester, addressee), greatest(requester, addressee));
create index if not exists friendships_addressee on public.friendships (addressee);

create table if not exists public.shared_packs (
  id                 uuid primary key default gen_random_uuid(),
  owner              uuid not null references public.users (id) on delete cascade,
  local_id           text not null check (local_id ~ '^[A-Za-z0-9_.-]{1,64}$'),
  object_key         uuid not null default gen_random_uuid(),
  name               text not null,
  visibility         text not null check (visibility in ('public', 'on_request')),
  minecraft_version  text not null default '',
  loader             text not null default '',
  loader_version     text not null default '',
  size_bytes         bigint not null default 0 check (size_bytes between 0 and 47185920),
  sha256             text not null default '',
  ready              boolean not null default false,
  updated_at         timestamptz not null default now(),
  unique (owner, local_id)
);

create table if not exists public.pack_requests (
  id          uuid primary key default gen_random_uuid(),
  pack_id     uuid not null references public.shared_packs (id) on delete cascade,
  requester   uuid not null references public.users (id) on delete cascade,
  status      text not null default 'pending' check (status in ('pending', 'approved', 'denied')),
  created_at  timestamptz not null default now(),
  unique (pack_id, requester)
);

create table if not exists public.upload_tickets (
  path        text primary key,
  owner       uuid not null references public.users (id) on delete cascade,
  expires_at  timestamptz not null
);
-- false — квиток лише на видалення архіву (старий або знятий з публікації шлях).
alter table public.upload_tickets add column if not exists can_write boolean not null default true;

-- Антиспам: журнал дій для лімітів «не більше N за період» (записи старші за добу прибираються).
-- bucket — '<дія>:<id користувача або хеш IP>'; самих IP-адрес тут немає.
create table if not exists public.rate_events (
  id          bigint generated always as identity primary key,
  bucket      text not null,
  created_at  timestamptz not null default now()
);
create index if not exists rate_events_bucket on public.rate_events (bucket, created_at);
create index if not exists rate_events_created on public.rate_events (created_at);

-- Секретна сіль для хешу IP: без неї хеш IPv4 легко підібрати перебором.
create table if not exists public.server_secrets (
  name   text primary key,
  value  text not null
);
insert into public.server_secrets (name, value)
values ('ip_salt', encode(extensions.gen_random_bytes(32), 'hex'))
on conflict (name) do nothing;

-- Ігрові ніки, під якими гравець грав за останню добу (щонайбільше 5 — як слотів у лаунчері).
create table if not exists public.user_characters (
  user_id    uuid not null references public.users (id) on delete cascade,
  character  text not null,
  last_used  timestamptz not null default now(),
  primary key (user_id, character)
);

alter table public.users          enable row level security;
alter table public.presence       enable row level security;
alter table public.friendships    enable row level security;
alter table public.shared_packs   enable row level security;
alter table public.pack_requests  enable row level security;
alter table public.upload_tickets enable row level security;
alter table public.rate_events     enable row level security;
alter table public.server_secrets  enable row level security;
alter table public.user_characters enable row level security;

revoke all on table public.users, public.presence, public.friendships,
                    public.shared_packs, public.pack_requests, public.upload_tickets,
                    public.rate_events, public.server_secrets, public.user_characters
  from public, anon, authenticated;

-- ───────────────────────────── допоміжні функції ─────────────────────────────

create or replace function public.tp_auth(p_user uuid, p_token text)
returns void
language plpgsql
security definer
set search_path = public, extensions
as $$
begin
  if p_user is null or p_token is null or p_token !~ '^[0-9a-f]{64}$' or not exists (
    select 1 from public.users
    where id = p_user
      and token_hash = encode(extensions.digest(p_token, 'sha256'), 'hex')
  ) then
    raise exception 'auth_failed' using errcode = '28000';
  end if;
  -- last_seen тут не оновлюється: його бачать друзі, а в режимі невидимки лаунчер теж ходить
  -- у RPC. «Був у мережі» оновлюють лише видимі статуси в update_presence.
end;
$$;

create or replace function public.tp_are_friends(a uuid, b uuid)
returns boolean
language sql
stable
security definer
set search_path = public
as $$
  select exists (
    select 1 from public.friendships
    where status = 'accepted'
      and least(requester, addressee) = least(a, b)
      and greatest(requester, addressee) = greatest(a, b)
  );
$$;

-- Текст від клієнта без керівних символів (переноси, нульові байти, bidi-підміни).
create or replace function public.tp_clean(p_text text)
returns text
language sql
immutable
set search_path = public
as $$
  select regexp_replace(coalesce(p_text, ''), '[[:cntrl:]‎‏‪-‮⁦-⁩]', '', 'g');
$$;

-- Перевірки для політик Storage. Запис / перезапис — лише за квитком на запис.
create or replace function public.can_upload_pack(p_path text)
returns boolean
language sql
stable
security definer
set search_path = public
as $$
  select exists (
    select 1 from public.upload_tickets
    where path = p_path and expires_at > now() and can_write
  );
$$;

-- Читання через API та видалення — за будь-яким чинним квитком.
create or replace function public.can_manage_pack(p_path text)
returns boolean
language sql
stable
security definer
set search_path = public
as $$
  select exists (
    select 1 from public.upload_tickets
    where path = p_path and expires_at > now()
  );
$$;

-- ── ліміти й антиспам ──
-- Блокування до кінця транзакції: без нього паралельні запити обійшли б перевірку «count < N».
create or replace function public.tp_lock(p_key text)
returns void
language sql
security definer
set search_path = public
as $$
  select pg_advisory_xact_lock(hashtextextended(p_key, 0));
$$;

-- Не більше p_max подій у p_bucket за p_window (вікно — до доби), інакше помилка p_error.
create or replace function public.tp_rate_check(
  p_bucket text, p_max integer, p_window interval, p_error text default 'rate_limited'
)
returns void
language plpgsql
security definer
set search_path = public
as $$
begin
  perform public.tp_lock('rate:' || p_bucket);
  if (select count(*) from public.rate_events
       where bucket = p_bucket and created_at > now() - p_window) >= p_max then
    raise exception '%', p_error;
  end if;
end;
$$;

create or replace function public.tp_rate_hit(p_bucket text)
returns void
language plpgsql
security definer
set search_path = public
as $$
begin
  -- skip locked: паралельні запити не чекають одне на одного через прибирання.
  delete from public.rate_events where id in (
    select id from public.rate_events where created_at < now() - interval '1 day'
     limit 500 for update skip locked
  );
  insert into public.rate_events (bucket) values (p_bucket);
end;
$$;

-- Анонімний ключ клієнта для ліміту реєстрацій: HMAC від IP (IPv6 — від мережі /64).
-- cf-connecting-ip ставить Cloudflare перед Supabase; перший елемент x-forwarded-for клієнт
-- може підробити, тож він лише запасний, а register_account має ще й загальну межу.
create or replace function public.tp_client_key()
returns text
language plpgsql
stable
security definer
set search_path = public, extensions
as $$
declare
  v_headers json;
  v_ip inet;
begin
  begin
    v_headers := nullif(current_setting('request.headers', true), '')::json;
    v_ip := trim(coalesce(
      nullif(v_headers ->> 'cf-connecting-ip', ''),
      nullif(split_part(coalesce(v_headers ->> 'x-forwarded-for', ''), ',', 1), '')
    ))::inet;
  exception when others then
    return null;
  end;
  if v_ip is null then
    return null;
  end if;
  if family(v_ip) = 6 then
    v_ip := network(set_masklen(v_ip, 64));
  end if;
  return encode(extensions.hmac(host(v_ip), (select value from public.server_secrets where name = 'ip_salt'), 'sha256'), 'hex');
end;
$$;

-- Друзі + власні вихідні заявки. Вхідні не рахуються: інакше чужі заявки забирали б місця гравця.
create or replace function public.tp_friend_count(p_user uuid)
returns bigint
language sql
stable
security definer
set search_path = public
as $$
  select count(*) from public.friendships
   where (status = 'accepted' and p_user in (requester, addressee))
      or (status = 'pending' and requester = p_user);
$$;

-- Нік для присутності: щонайбільше 5 різних за добу. Шостий не ламає heartbeat — друзі просто
-- не побачать ніка (повертається '').
create or replace function public.tp_character_slot(p_user uuid, p_character text)
returns text
language plpgsql
security definer
set search_path = public
as $$
declare
  v_key text := lower(coalesce(p_character, ''));
begin
  if v_key = '' then
    return '';
  end if;
  perform public.tp_lock('character:' || p_user::text);
  delete from public.user_characters where user_id = p_user and last_used < now() - interval '1 day';
  if exists (select 1 from public.user_characters where user_id = p_user and character = v_key) then
    -- Heartbeat іде щохвилини — оновлюємо запис не частіше ніж раз на годину.
    update public.user_characters set last_used = now()
     where user_id = p_user and character = v_key and last_used < now() - interval '1 hour';
    return p_character;
  end if;
  if (select count(*) from public.user_characters where user_id = p_user) >= 5 then
    return '';
  end if;
  insert into public.user_characters (user_id, character) values (p_user, v_key);
  return p_character;
end;
$$;

revoke execute on function
  public.tp_lock(text),
  public.tp_rate_check(text, integer, interval, text),
  public.tp_rate_hit(text),
  public.tp_client_key(),
  public.tp_friend_count(uuid),
  public.tp_character_slot(uuid, text)
from public, anon, authenticated;

revoke execute on function public.tp_auth(uuid, text) from public, anon, authenticated;
revoke execute on function public.tp_are_friends(uuid, uuid) from public, anon, authenticated;
revoke execute on function public.tp_clean(text) from public, anon, authenticated;
grant execute on function public.can_upload_pack(text) to anon, authenticated;
grant execute on function public.can_manage_pack(text) to anon, authenticated;

-- ───────────────────────────── акаунт ─────────────────────────────

-- Реєстрація @username. Якщо ім'я (без урахування регістру) вже належить цьому ж токену —
-- повертає наявний акаунт (повторний вхід на тому ж комп'ютері). Інакше — username_taken.
-- Ім'я завжди зберігається в нижньому регістрі (старі лаунчери можуть надіслати «SteveUA»).
create or replace function public.register_account(p_username text, p_token_hash text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_id uuid;
  v_hash text;
  v_name text;
  v_client text;
begin
  if p_username is null or p_username !~ '^[A-Za-z0-9_]{3,20}$' then
    raise exception 'invalid_username';
  end if;
  p_username := lower(p_username);
  if p_token_hash is null or p_token_hash !~ '^[0-9a-f]{64}$' then
    raise exception 'invalid_token';
  end if;

  select id, token_hash, username into v_id, v_hash, v_name
  from public.users where lower(username) = lower(p_username);

  if v_id is not null then
    if v_hash = p_token_hash then
      update public.users set last_seen = now(), username = lower(username) where id = v_id;
      insert into public.presence (user_id, status) values (v_id, 'online')
        on conflict (user_id) do update set status = 'online', updated_at = now();
      return json_build_object('id', v_id, 'username', lower(v_name), 'created', false);
    end if;
    raise exception 'username_taken';
  end if;

  -- Захист від масових реєстрацій: повторний вхід (вище) не рахується, лише нові акаунти.
  -- 10 за годину й 30 за добу з однієї адреси (із запасом для спільного NAT) і 300 за годину загалом.
  v_client := public.tp_client_key();
  if v_client is not null then
    perform public.tp_rate_check('register:' || v_client, 10, interval '1 hour');
    perform public.tp_rate_check('register:' || v_client, 30, interval '1 day');
  end if;
  perform public.tp_rate_check('register', 300, interval '1 hour');

  begin
    insert into public.users (username, token_hash) values (p_username, p_token_hash)
      returning id into v_id;
  exception when unique_violation then
    raise exception 'username_taken';
  end;
  perform public.tp_rate_hit('register');
  if v_client is not null then
    perform public.tp_rate_hit('register:' || v_client);
  end if;
  insert into public.presence (user_id, status) values (v_id, 'online');
  return json_build_object('id', v_id, 'username', p_username, 'created', true);
end;
$$;

-- v0.4.3: новий секрет акаунта (кнопка «Згенерувати новий» і автоматично після входу з кодом
-- відновлення). Перевіряє чинний токен і замінює token_hash — старий код відновлення більше
-- не працює. Повторний виклик з тим самим новим хешем нічого не ламає (ідемпотентно).
create or replace function public.rotate_token(p_user uuid, p_token text, p_new_hash text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
begin
  if p_new_hash is null or p_new_hash !~ '^[0-9a-f]{64}$' then
    raise exception 'invalid_token';
  end if;
  -- Уже замінено цим самим хешем (повтор після обірваної відповіді) — успіх.
  if exists (select 1 from public.users where id = p_user and token_hash = p_new_hash) then
    return json_build_object('ok', true);
  end if;
  perform public.tp_auth(p_user, p_token);
  update public.users set token_hash = p_new_hash where id = p_user;
  return json_build_object('ok', true);
end;
$$;

create or replace function public.sign_out(p_user uuid, p_token text)
returns void
language plpgsql
security definer
set search_path = public, extensions
as $$
begin
  perform public.tp_auth(p_user, p_token);
  update public.presence
     set status = 'offline', pack_name = '', pack_type = '', instance_id = '',
         project_code = '', project_name = '', shared_pack_id = null,
         started_at = null, updated_at = now()
   where user_id = p_user;
end;
$$;

-- v0.5.1: дані для вкладки «Акаунт → Керування акаунтом».
create or replace function public.account_info(p_user uuid, p_token text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_result json;
begin
  perform public.tp_auth(p_user, p_token);
  select json_build_object(
    'id', u.id,
    'username', u.username,
    'created_at', u.created_at,
    'friends', (select count(*) from public.friendships f
                 where f.status = 'accepted' and p_user in (f.requester, f.addressee)),
    'incoming', (select count(*) from public.friendships f
                  where f.status = 'pending' and f.addressee = p_user),
    'shared_packs', (select count(*) from public.shared_packs sp where sp.owner = p_user)
  ) into v_result
  from public.users u where u.id = p_user;
  return v_result;
end;
$$;

-- v0.5.1: зміна @username. Лише власник (tp_auth по token_hash), ім'я — лише [a-z0-9_]{3,20},
-- унікальність без урахування регістру гарантує індекс users_username_lower.
create or replace function public.rename_account(p_user uuid, p_token text, p_username text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_name text := lower(coalesce(p_username, ''));
begin
  perform public.tp_auth(p_user, p_token);
  if v_name !~ '^[a-z0-9_]{3,20}$' then
    raise exception 'invalid_username';
  end if;
  if exists (select 1 from public.users where lower(username) = v_name and id <> p_user) then
    raise exception 'username_taken';
  end if;
  if exists (select 1 from public.users where id = p_user and username = v_name) then
    return json_build_object('id', p_user, 'username', v_name);
  end if;
  perform public.tp_rate_check('rename:' || p_user::text, 5, interval '1 day');
  begin
    update public.users set username = v_name where id = p_user;
  exception when unique_violation then
    raise exception 'username_taken';
  end;
  perform public.tp_rate_hit('rename:' || p_user::text);
  return json_build_object('id', p_user, 'username', v_name);
end;
$$;

-- v0.5.1: повне видалення акаунта, крок 1. Подвійне підтвердження на сервері: окрім токена
-- потрібен власний @username. Повертає шляхи архівів спільних збірок і видає на них
-- 5-хвилинні квитки ЛИШЕ на видалення — лаунчер прибирає файли через Storage API
-- (пряме видалення рядків storage.objects Supabase не дозволяє).
create or replace function public.delete_account_prepare(p_user uuid, p_token text, p_username text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_paths json;
begin
  perform public.tp_auth(p_user, p_token);
  if not exists (select 1 from public.users where id = p_user and username = lower(coalesce(p_username, ''))) then
    raise exception 'confirm_mismatch';
  end if;
  -- Поточні архіви + «сироти» в теці гравця (старі копії, які не вдалося прибрати раніше).
  with paths as (
    select p_user::text || '/' || sp.object_key::text || '.zip' as path
      from public.shared_packs sp where sp.owner = p_user
    union
    select o.name from storage.objects o
     where o.bucket_id = 'shared-packs' and o.name like p_user::text || '/%'
  ), tickets as (
    insert into public.upload_tickets (path, owner, expires_at, can_write)
    select p.path, p_user, now() + interval '5 minutes', false from paths p
    on conflict (path) do update set expires_at = excluded.expires_at, can_write = false
    returning path
  )
  select coalesce(json_agg(t.path), '[]'::json) into v_paths from tickets t;
  return json_build_object('paths', v_paths);
end;
$$;

-- v0.5.1: крок 2 — видаляє користувача. Каскад прибирає presence, friendships (заявки й друзів),
-- shared_packs (разом із pack_requests на них), власні pack_requests та upload_tickets.
create or replace function public.delete_account(p_user uuid, p_token text, p_username text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
begin
  perform public.tp_auth(p_user, p_token);
  delete from public.users where id = p_user and username = lower(coalesce(p_username, ''));
  if not found then
    raise exception 'confirm_mismatch';
  end if;
  return json_build_object('deleted', true);
end;
$$;

-- ───────────────────────────── Rich Presence ─────────────────────────────

create or replace function public.update_presence(
  p_user uuid,
  p_token text,
  p_status text,
  p_character text default '',
  p_pack_name text default '',
  p_pack_type text default '',
  p_instance_id text default '',
  p_project_code text default '',
  p_project_name text default '',
  p_shared_pack_id uuid default null,
  p_started_at timestamptz default null
)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_type text := coalesce(p_pack_type, '');
  v_character text := left(regexp_replace(coalesce(p_character, ''), '[^A-Za-z0-9_]', '', 'g'), 16);
  v_started timestamptz;
begin
  perform public.tp_auth(p_user, p_token);
  -- `null not in (...)` дає null, а не true — тож null перевіряємо окремо.
  if p_status is null or p_status not in ('online', 'playing', 'offline') then
    raise exception 'invalid_status';
  end if;
  -- «Був у мережі» — лише для видимих статусів: режим невидимки шле 'offline' і не світиться.
  if p_status <> 'offline' then
    update public.users set last_seen = now() where id = p_user;
  end if;

  if p_status <> 'playing' then
    insert into public.presence (user_id, status, character, updated_at)
    values (p_user, p_status, v_character, now())
    on conflict (user_id) do update
      set status = excluded.status, character = excluded.character,
          pack_name = '', pack_type = '', instance_id = '', project_code = '',
          project_name = '', shared_pack_id = null, started_at = null, updated_at = now();
    return json_build_object('server_now', now());
  end if;

  if v_type not in ('project', 'custom_private', 'custom_public', 'custom_request') then
    raise exception 'invalid_pack_type';
  end if;
  -- Код проєкту потрапляє в connect_project друзів — лише безпечні символи.
  if v_type = 'project' and (coalesce(p_project_code, '') !~ '^[A-Za-z0-9_./-]{1,120}$'
                             or position('..' in p_project_code) > 0) then
    raise exception 'invalid_project_code';
  end if;
  if coalesce(p_instance_id, '') !~ '^[A-Za-z0-9_.-]{0,64}$' then
    raise exception 'invalid_instance';
  end if;
  v_character := public.tp_character_slot(p_user, v_character);
  -- Час старту — з годинника сервера (без розсинхрону годинників друзів), але сесія,
  -- що вже триває (перезапуск лаунчера під час гри), зберігає свій справжній старт.
  v_started := case
    when p_started_at is null or p_started_at > now() - interval '2 minutes' then now()
    else greatest(p_started_at, now() - interval '24 hours')
  end;

  insert into public.presence as pr (
    user_id, status, character, pack_name, pack_type, instance_id,
    project_code, project_name, shared_pack_id, started_at, updated_at
  ) values (
    p_user, 'playing', v_character,
    case when v_type = 'custom_private' then '' else left(public.tp_clean(p_pack_name), 80) end,
    v_type, coalesce(p_instance_id, ''),
    case when v_type = 'project' then p_project_code else '' end,
    case when v_type = 'project' then left(public.tp_clean(p_project_name), 80) else '' end,
    -- Чужий id збірки сюди підставити можна, але social_snapshot показує лише збірки власника.
    case when v_type in ('custom_public', 'custom_request') then p_shared_pack_id else null end,
    v_started, now()
  )
  on conflict (user_id) do update
    set status = 'playing',
        character = excluded.character,
        pack_name = excluded.pack_name,
        pack_type = excluded.pack_type,
        instance_id = excluded.instance_id,
        project_code = excluded.project_code,
        project_name = excluded.project_name,
        shared_pack_id = excluded.shared_pack_id,
        started_at = case
          when pr.status = 'playing' and pr.instance_id = excluded.instance_id and pr.started_at is not null
            then pr.started_at
          else excluded.started_at
        end,
        updated_at = now();
  return json_build_object('server_now', now());
end;
$$;

-- ───────────────────────────── друзі ─────────────────────────────

-- Усе для вкладки «Друзі» одним запитом: друзі зі статусом (присутність старша за 150 с
-- вважається офлайном — лаунчер міг закритися аварійно), заявки та запити на доступ.
create or replace function public.social_snapshot(p_user uuid, p_token text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_result json;
begin
  perform public.tp_auth(p_user, p_token);
  select json_build_object(
    'server_now', now(),
    'friends', coalesce((
      select json_agg(f order by f.rank, lower(f.username))
      from (
        select
          u.id as user_id,
          u.username,
          s.status,
          case s.status when 'playing' then 0 when 'online' then 1 else 2 end as rank,
          case when s.status = 'playing' then p.character else '' end as character,
          case when s.status = 'playing' then p.pack_name else '' end as pack_name,
          case when s.status = 'playing' then p.pack_type else '' end as pack_type,
          -- Локальний id потрібен друзям лише для збірок проєкту; для власних він не передається.
          case when s.status = 'playing' and p.pack_type = 'project' then p.instance_id else '' end as instance_id,
          case when s.status = 'playing' then p.project_code else '' end as project_code,
          case when s.status = 'playing' then p.project_name else '' end as project_name,
          case when s.status = 'playing' and sp.id is not null then sp.id end as shared_pack_id,
          case when s.status = 'playing' then p.started_at end as started_at,
          case
            when s.status <> 'playing' or sp.id is null then 'none'
            when sp.visibility = 'public' then 'public'
            else coalesce(rq.status, 'none')
          end as access,
          u.last_seen,
          coalesce((
            select json_agg(json_build_object(
              'id', x.id, 'name', x.name, 'visibility', x.visibility,
              'minecraft_version', x.minecraft_version, 'loader', x.loader,
              'size_bytes', x.size_bytes,
              'access', case when x.visibility = 'public' then 'public'
                             else coalesce((select r.status from public.pack_requests r
                                            where r.pack_id = x.id and r.requester = p_user), 'none') end
            ) order by x.updated_at desc)
            from public.shared_packs x
            where x.owner = u.id and x.ready
          ), '[]'::json) as packs
        from public.friendships fr
        join public.users u
          on u.id = case when fr.requester = p_user then fr.addressee else fr.requester end
        left join public.presence p on p.user_id = u.id
        cross join lateral (
          select case
            when p.user_id is null or p.updated_at < now() - interval '150 seconds' then 'offline'
            else p.status
          end as status
        ) s
        left join public.shared_packs sp
          on sp.id = p.shared_pack_id and sp.owner = u.id and sp.ready
        left join public.pack_requests rq
          on rq.pack_id = sp.id and rq.requester = p_user
        where fr.status = 'accepted' and p_user in (fr.requester, fr.addressee)
      ) f
    ), '[]'::json),
    'incoming', coalesce((
      select json_agg(json_build_object('id', fr.id, 'user_id', u.id, 'username', u.username,
                                        'created_at', fr.created_at) order by fr.created_at desc)
      from public.friendships fr join public.users u on u.id = fr.requester
      where fr.addressee = p_user and fr.status = 'pending'
    ), '[]'::json),
    'outgoing', coalesce((
      select json_agg(json_build_object('id', fr.id, 'user_id', u.id, 'username', u.username,
                                        'created_at', fr.created_at) order by fr.created_at desc)
      from public.friendships fr join public.users u on u.id = fr.addressee
      where fr.requester = p_user and fr.status = 'pending'
    ), '[]'::json),
    'pack_requests', coalesce((
      select json_agg(json_build_object('id', r.id, 'pack_id', sp.id, 'pack_name', sp.name,
                                        'user_id', u.id, 'username', u.username,
                                        'created_at', r.created_at) order by r.created_at desc)
      from public.pack_requests r
      join public.shared_packs sp on sp.id = r.pack_id
      join public.users u on u.id = r.requester
      where sp.owner = p_user and r.status = 'pending'
    ), '[]'::json)
  ) into v_result;
  return v_result;
end;
$$;

-- Пошук за префіксом @username. Запит очищається до [A-Za-z0-9_], а порівняння — без LIKE
-- (у LIKE «_» і «%» — шаблони: «a_» знаходило б «ab»). PostgREST-фільтри тут не беруть участі.
create or replace function public.search_users(p_user uuid, p_token text, p_query text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_query text := left(lower(regexp_replace(coalesce(p_query, ''), '[^A-Za-z0-9_]', '', 'g')), 20);
begin
  perform public.tp_auth(p_user, p_token);
  if length(v_query) < 2 then
    return '[]'::json;
  end if;
  return coalesce((
    select json_agg(json_build_object('user_id', r.user_id, 'username', r.username, 'relation', r.relation)
                    order by r.exact desc, length(r.username), lower(r.username))
    from (
      select u.id as user_id, u.username,
             lower(u.username) = v_query as exact,
             case
               when fr.id is null then 'none'
               when fr.status = 'accepted' then 'friend'
               when fr.requester = p_user then 'outgoing'
               else 'incoming'
             end as relation
      from public.users u
      left join public.friendships fr
        on least(fr.requester, fr.addressee) = least(u.id, p_user)
       and greatest(fr.requester, fr.addressee) = greatest(u.id, p_user)
      where u.id <> p_user and left(lower(u.username), length(v_query)) = v_query
      order by lower(u.username) = v_query desc, length(u.username)
      limit 8
    ) r
  ), '[]'::json);
end;
$$;

create or replace function public.send_friend_request(p_user uuid, p_token text, p_username text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_target uuid;
  v_row public.friendships%rowtype;
begin
  perform public.tp_auth(p_user, p_token);
  select id into v_target from public.users
   where lower(username) = lower(ltrim(coalesce(p_username, ''), '@'));
  if v_target is null then
    raise exception 'user_not_found';
  end if;
  if v_target = p_user then
    raise exception 'cannot_add_self';
  end if;
  perform public.tp_lock('friends:' || p_user::text);

  select * into v_row from public.friendships
   where least(requester, addressee) = least(p_user, v_target)
     and greatest(requester, addressee) = greatest(p_user, v_target);

  if found then
    if v_row.status = 'accepted' then
      return json_build_object('status', 'already_friends');
    elsif v_row.requester = p_user then
      return json_build_object('status', 'already_sent');
    else
      -- Зустрічна заявка: друг уже запросив нас — просто приймаємо.
      if public.tp_friend_count(p_user) >= 300 then
        raise exception 'too_many';
      end if;
      update public.friendships set status = 'accepted' where id = v_row.id;
      return json_build_object('status', 'accepted');
    end if;
  end if;

  if public.tp_friend_count(p_user) >= 300 then
    raise exception 'too_many';
  end if;
  if (select count(*) from public.friendships where requester = p_user and status = 'pending') >= 50 then
    raise exception 'too_many_pending';
  end if;
  -- Чужа скринька заявок теж не безмежна (флуд із багатьох акаунтів).
  if (select count(*) from public.friendships where addressee = v_target and status = 'pending') >= 200 then
    raise exception 'inbox_full';
  end if;
  -- Відхилену заявку тій самій людині можна повторити лише за добу.
  perform public.tp_rate_check('friend_denied:' || p_user::text || ':' || v_target::text, 1, interval '1 day', 'friend_cooldown');
  -- «Надіслати → скасувати → надіслати» теж рахується: ліміт на дії, а не лише на наявні заявки.
  perform public.tp_rate_check('friend:' || p_user::text, 30, interval '1 hour');
  perform public.tp_rate_check('friend:' || p_user::text, 100, interval '1 day');
  begin
    insert into public.friendships (requester, addressee) values (p_user, v_target);
  exception when unique_violation then
    -- Подвійний клік / зустрічна заявка в ту саму мить.
    return json_build_object('status', 'already_sent');
  end;
  perform public.tp_rate_hit('friend:' || p_user::text);
  return json_build_object('status', 'sent');
end;
$$;

-- Прийняти / відхилити можна лише заявку, адресовану саме тобі.
create or replace function public.respond_friend_request(p_user uuid, p_token text, p_request uuid, p_accept boolean)
returns void
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_requester uuid;
begin
  perform public.tp_auth(p_user, p_token);
  perform public.tp_lock('friends:' || p_user::text);
  if p_accept then
    if public.tp_friend_count(p_user) >= 300 then
      raise exception 'too_many';
    end if;
    update public.friendships set status = 'accepted'
     where id = p_request and addressee = p_user and status = 'pending'
     returning requester into v_requester;
  else
    delete from public.friendships
     where id = p_request and addressee = p_user and status = 'pending'
     returning requester into v_requester;
  end if;
  if v_requester is null then
    raise exception 'request_not_found';
  end if;
  if not coalesce(p_accept, false) then
    perform public.tp_rate_hit('friend_denied:' || v_requester::text || ':' || p_user::text);
  end if;
end;
$$;

-- Видалити друга або скасувати власну заявку. Доступи до збірок між вами теж скасовуються.
create or replace function public.remove_friend(p_user uuid, p_token text, p_friend uuid)
returns void
language plpgsql
security definer
set search_path = public, extensions
as $$
begin
  perform public.tp_auth(p_user, p_token);
  delete from public.friendships
   where least(requester, addressee) = least(p_user, p_friend)
     and greatest(requester, addressee) = greatest(p_user, p_friend);
  delete from public.pack_requests r
   using public.shared_packs sp
   where sp.id = r.pack_id
     and ((sp.owner = p_user and r.requester = p_friend)
       or (sp.owner = p_friend and r.requester = p_user));
end;
$$;

-- ───────────────────────────── спільні збірки ─────────────────────────────

-- Крок 1 публікації: запис у shared_packs (ready = false) + квиток на завантаження архіву.
-- Повертає шлях для Storage і (якщо був) старий шлях, який треба прибрати.
create or replace function public.publish_pack(
  p_user uuid,
  p_token text,
  p_local_id text,
  p_name text,
  p_visibility text,
  p_minecraft_version text,
  p_loader text,
  p_loader_version text,
  p_size bigint,
  p_sha256 text
)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_id uuid;
  v_old_key uuid;
  v_key uuid := gen_random_uuid();
  v_path text;
  v_old_path text;
begin
  perform public.tp_auth(p_user, p_token);
  if p_visibility is null or p_visibility not in ('public', 'on_request') then
    raise exception 'invalid_visibility';
  end if;
  if p_local_id is null or p_local_id !~ '^[A-Za-z0-9_.-]{1,64}$' then
    raise exception 'invalid_pack';
  end if;
  if p_size is null or p_size < 0 or p_size > 47185920 then
    raise exception 'pack_too_large';
  end if;
  if p_sha256 is null or p_sha256 !~ '^[0-9a-f]{64}$' then
    raise exception 'invalid_hash';
  end if;
  perform public.tp_lock('packs:' || p_user::text);
  if (select count(*) from public.shared_packs where owner = p_user and local_id <> p_local_id) >= 30 then
    raise exception 'too_many_packs';
  end if;
  -- Кожна публікація дає новий шлях. Без цих меж змінений клієнт міг би заливати архів за архівом,
  -- не видаляючи старих: 30 збірок + запас на копії, які ще не прибрано.
  if (select count(*) from storage.objects
       where bucket_id = 'shared-packs' and name like p_user::text || '/%') >= 45 then
    raise exception 'storage_quota';
  end if;
  perform public.tp_rate_check('publish:' || p_user::text, 60, interval '1 hour');
  perform public.tp_rate_check('publish:' || p_user::text, 200, interval '1 day');
  perform public.tp_rate_hit('publish:' || p_user::text);
  -- Квиток на запис — лише один на збірку: попередня незавершена публікація втрачає право запису.
  update public.upload_tickets t set can_write = false
    from public.shared_packs sp
   where sp.owner = p_user and sp.local_id = p_local_id
     and t.path = p_user::text || '/' || sp.object_key::text || '.zip';

  select object_key into v_old_key from public.shared_packs
   where owner = p_user and local_id = p_local_id;

  insert into public.shared_packs as sp (
    owner, local_id, object_key, name, visibility, minecraft_version, loader,
    loader_version, size_bytes, sha256, ready, updated_at
  ) values (
    p_user, p_local_id, v_key, left(coalesce(nullif(trim(public.tp_clean(p_name)), ''), 'Modpack'), 40), p_visibility,
    left(public.tp_clean(p_minecraft_version), 40), left(public.tp_clean(p_loader), 20),
    left(public.tp_clean(p_loader_version), 60), p_size, p_sha256, false, now()
  )
  on conflict (owner, local_id) do update
    set object_key = excluded.object_key, name = excluded.name, visibility = excluded.visibility,
        minecraft_version = excluded.minecraft_version, loader = excluded.loader,
        loader_version = excluded.loader_version, size_bytes = excluded.size_bytes,
        sha256 = excluded.sha256, ready = false, updated_at = now()
  returning id into v_id;

  delete from public.upload_tickets where expires_at < now();
  v_path := p_user::text || '/' || v_key::text || '.zip';
  insert into public.upload_tickets (path, owner, expires_at)
  values (v_path, p_user, now() + interval '15 minutes')
  on conflict (path) do update set expires_at = excluded.expires_at, can_write = true;

  if v_old_key is not null then
    -- Старий шлях могли бачити друзі: квиток лише на видалення й лише на 2 хвилини — інакше
    -- будь-хто, хто знає шлях, міг би залити туди власний файл.
    v_old_path := p_user::text || '/' || v_old_key::text || '.zip';
    insert into public.upload_tickets (path, owner, expires_at, can_write)
    values (v_old_path, p_user, now() + interval '2 minutes', false)
    on conflict (path) do update set expires_at = excluded.expires_at, can_write = false;
  end if;

  return json_build_object('id', v_id, 'path', v_path, 'old_path', v_old_path);
end;
$$;

-- Крок 2 публікації: архів завантажено — збірка стає видимою друзям, квиток гаситься.
create or replace function public.finish_pack_upload(p_user uuid, p_token text, p_pack uuid)
returns void
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_key uuid;
  v_size bigint;
begin
  perform public.tp_auth(p_user, p_token);
  select object_key, size_bytes into v_key, v_size from public.shared_packs
   where id = p_pack and owner = p_user for update;
  if v_key is null then
    raise exception 'pack_not_found';
  end if;
  -- Розмір і тип беремо з метаданих Storage, а не зі слів клієнта: збірка стає видимою друзям,
  -- лише коли саме заявлений архів справді завантажено.
  if not exists (
    select 1 from storage.objects o
     where o.bucket_id = 'shared-packs'
       and o.name = p_user::text || '/' || v_key::text || '.zip'
       and (o.metadata ->> 'size')::bigint = v_size
       and o.metadata ->> 'mimetype' = 'application/zip'
  ) then
    raise exception 'upload_mismatch';
  end if;
  update public.shared_packs set ready = true, updated_at = now() where id = p_pack;
  delete from public.upload_tickets where path = p_user::text || '/' || v_key::text || '.zip';
end;
$$;

-- Збірка стала приватною (або видалена): прибираємо запис (разом із запитами доступу)
-- і видаємо 2-хвилинний квиток на видалення архіву зі Storage.
create or replace function public.unpublish_pack(p_user uuid, p_token text, p_local_id text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_key uuid;
  v_path text;
begin
  perform public.tp_auth(p_user, p_token);
  delete from public.shared_packs where owner = p_user and local_id = p_local_id
    returning object_key into v_key;
  if v_key is null then
    return json_build_object('path', null);
  end if;
  v_path := p_user::text || '/' || v_key::text || '.zip';
  insert into public.upload_tickets (path, owner, expires_at, can_write)
  values (v_path, p_user, now() + interval '2 minutes', false)
  on conflict (path) do update set expires_at = excluded.expires_at, can_write = false;
  return json_build_object('path', v_path);
end;
$$;

create or replace function public.request_pack_access(p_user uuid, p_token text, p_pack uuid)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_pack public.shared_packs%rowtype;
  v_status text;
begin
  perform public.tp_auth(p_user, p_token);
  select * into v_pack from public.shared_packs where id = p_pack and ready;
  if not found then
    raise exception 'pack_not_found';
  end if;
  if not public.tp_are_friends(p_user, v_pack.owner) then
    raise exception 'not_friends';
  end if;
  if v_pack.visibility = 'public' then
    return json_build_object('status', 'public');
  end if;
  -- Після відмови повторно попросити можна не раніше ніж за 10 хвилин (без спаму власнику).
  if exists (select 1 from public.pack_requests
              where pack_id = p_pack and requester = p_user and status = 'denied'
                and created_at > now() - interval '10 minutes') then
    raise exception 'request_cooldown';
  end if;
  -- Запит уже чекає або схвалений — нічого нового не створюємо й ліміт не витрачаємо.
  select status into v_status from public.pack_requests
   where pack_id = p_pack and requester = p_user and status in ('pending', 'approved');
  if v_status is not null then
    return json_build_object('status', v_status);
  end if;
  perform public.tp_lock('pack_requests:' || p_user::text);
  if (select count(*) from public.pack_requests where requester = p_user and status = 'pending') >= 30 then
    raise exception 'too_many_pending';
  end if;
  perform public.tp_rate_check('pack_request:' || p_user::text, 30, interval '1 hour');
  perform public.tp_rate_hit('pack_request:' || p_user::text);
  insert into public.pack_requests as r (pack_id, requester)
  values (p_pack, p_user)
  on conflict (pack_id, requester) do update
    set status = case when r.status = 'approved' then 'approved' else 'pending' end,
        created_at = case when r.status in ('approved', 'pending') then r.created_at else now() end
  returning status into v_status;
  return json_build_object('status', v_status);
end;
$$;

-- Схвалити / відхилити можна лише запит до ВЛАСНОЇ збірки.
create or replace function public.respond_pack_request(p_user uuid, p_token text, p_request uuid, p_approve boolean)
returns void
language plpgsql
security definer
set search_path = public, extensions
as $$
begin
  perform public.tp_auth(p_user, p_token);
  update public.pack_requests r
     set status = case when p_approve then 'approved' else 'denied' end,
         created_at = now()
    from public.shared_packs sp
   where r.id = p_request and sp.id = r.pack_id and sp.owner = p_user;
  if not found then
    raise exception 'request_not_found';
  end if;
end;
$$;

-- Шлях до архіву — лише власнику, або другу для публічної збірки / зі схваленим доступом.
create or replace function public.get_pack_download(p_user uuid, p_token text, p_pack uuid)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_pack public.shared_packs%rowtype;
  v_owner text;
begin
  perform public.tp_auth(p_user, p_token);
  select * into v_pack from public.shared_packs where id = p_pack and ready;
  if not found then
    raise exception 'pack_not_found';
  end if;
  if v_pack.owner <> p_user then
    if not public.tp_are_friends(p_user, v_pack.owner) then
      raise exception 'not_friends';
    end if;
    if v_pack.visibility = 'on_request' and not exists (
      select 1 from public.pack_requests
       where pack_id = p_pack and requester = p_user and status = 'approved'
    ) then
      raise exception 'access_denied';
    end if;
  end if;
  select username into v_owner from public.users where id = v_pack.owner;
  return json_build_object(
    'id', v_pack.id,
    'name', v_pack.name,
    'owner_username', v_owner,
    'path', v_pack.owner::text || '/' || v_pack.object_key::text || '.zip',
    'size_bytes', v_pack.size_bytes,
    'sha256', v_pack.sha256,
    'minecraft_version', v_pack.minecraft_version,
    'loader', v_pack.loader,
    'loader_version', v_pack.loader_version
  );
end;
$$;

-- Postgres за замовчуванням дає EXECUTE усім (PUBLIC): спершу забираємо, потім видаємо
-- лише потрібні RPC ролям anon / authenticated.
revoke execute on function
  public.register_account(text, text),
  public.sign_out(uuid, text),
  public.rotate_token(uuid, text, text),
  public.update_presence(uuid, text, text, text, text, text, text, text, text, uuid, timestamptz),
  public.social_snapshot(uuid, text),
  public.search_users(uuid, text, text),
  public.send_friend_request(uuid, text, text),
  public.respond_friend_request(uuid, text, uuid, boolean),
  public.remove_friend(uuid, text, uuid),
  public.publish_pack(uuid, text, text, text, text, text, text, text, bigint, text),
  public.finish_pack_upload(uuid, text, uuid),
  public.unpublish_pack(uuid, text, text),
  public.request_pack_access(uuid, text, uuid),
  public.respond_pack_request(uuid, text, uuid, boolean),
  public.get_pack_download(uuid, text, uuid),
  public.account_info(uuid, text),
  public.rename_account(uuid, text, text),
  public.delete_account_prepare(uuid, text, text),
  public.delete_account(uuid, text, text)
from public;

grant execute on function
  public.register_account(text, text),
  public.sign_out(uuid, text),
  public.rotate_token(uuid, text, text),
  public.update_presence(uuid, text, text, text, text, text, text, text, text, uuid, timestamptz),
  public.social_snapshot(uuid, text),
  public.search_users(uuid, text, text),
  public.send_friend_request(uuid, text, text),
  public.respond_friend_request(uuid, text, uuid, boolean),
  public.remove_friend(uuid, text, uuid),
  public.publish_pack(uuid, text, text, text, text, text, text, text, bigint, text),
  public.finish_pack_upload(uuid, text, uuid),
  public.unpublish_pack(uuid, text, text),
  public.request_pack_access(uuid, text, uuid),
  public.respond_pack_request(uuid, text, uuid, boolean),
  public.get_pack_download(uuid, text, uuid),
  public.account_info(uuid, text),
  public.rename_account(uuid, text, text),
  public.delete_account_prepare(uuid, text, text),
  public.delete_account(uuid, text, text)
to anon, authenticated;

-- ───────────────────────────── адмін-панель проєкту ─────────────────────────────
-- Хто з учасників проєкту бачить які збірки. Код проєкту зберігається в нижньому регістрі
-- ('hdteam'). Це керування списком збірок у лаунчері, а не захист файлів: самі збірки лежать
-- у репозиторії проєкту на GitHub.
--
-- Перший гравець, який підключив проєкт (sync_project_membership), стає його адміном, якщо
-- адміна ще немає. Призначити адміна вручну (Supabase → SQL Editor):
--
--   update public.project_members set role = 'admin'
--    where project_code = 'hdteam'
--      and user_id = (select id from public.users where username = 'твій_username');
--
-- (Гравець з'являється в project_members після першого запуску лаунчера з підключеним проєктом.)

create table if not exists public.project_settings (
  project_code           text primary key check (project_code ~ '^[a-z0-9_./-]{1,120}$'),
  default_mode           text not null default 'whitelist' check (default_mode in ('whitelist', 'blacklist')),
  default_allowed_packs  text[] not null default '{}',
  updated_at             timestamptz default now()
);

create table if not exists public.project_members (
  project_code     text not null check (project_code ~ '^[a-z0-9_./-]{1,120}$'),
  user_id          uuid references public.users (id) on delete cascade not null,
  role             text not null default 'member' check (role in ('admin', 'member')),
  custom_override  boolean not null default false,
  allowed_packs    text[] not null default '{}',
  denied_packs     text[] not null default '{}',
  joined_at        timestamptz default now(),
  primary key (project_code, user_id)
);
create index if not exists project_members_user on public.project_members (user_id);

alter table public.project_settings enable row level security;
alter table public.project_members  enable row level security;
revoke all on table public.project_settings, public.project_members from public, anon, authenticated;

-- Код проєкту від клієнта → нижній регістр (ті самі символи, що й у presence.project_code).
create or replace function public.tp_project_code(p_code text)
returns text
language plpgsql
immutable
set search_path = public
as $$
declare
  v_code text := lower(trim(coalesce(p_code, '')));
begin
  if v_code !~ '^[a-z0-9_./-]{1,120}$' or position('..' in v_code) > 0 then
    raise exception 'invalid_project_code';
  end if;
  return v_code;
end;
$$;

-- Список id збірок: лише безпечні id (як is_safe_id у лаунчері), без повторів, не більше 200.
create or replace function public.tp_pack_list(p_packs text[])
returns text[]
language sql
immutable
set search_path = public
as $$
  select coalesce(array_agg(s.id order by s.pos), '{}'::text[])
  from (
    select lower(trim(x)) as id, min(ord) as pos
    from unnest(coalesce(p_packs, '{}'::text[])) with ordinality as t(x, ord)
    where lower(trim(x)) ~ '^[a-z0-9][a-z0-9_-]{0,47}$'
    group by lower(trim(x))
    order by min(ord)
    limit 200
  ) s;
$$;

-- Автентифікація + перевірка, що викликач — адмін цього проєкту. Повертає код проєкту.
create or replace function public.tp_project_admin(p_user uuid, p_token text, p_project_code text)
returns text
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_code text;
begin
  perform public.tp_auth(p_user, p_token);
  v_code := public.tp_project_code(p_project_code);
  if not exists (
    select 1 from public.project_members
    where project_code = v_code and user_id = p_user and role = 'admin'
  ) then
    raise exception 'not_admin';
  end if;
  return v_code;
end;
$$;

-- Правила видимості збірок для гравця (і реєстрація в проєкті під час підключення / синхронізації).
-- Поки адмін не зберіг правила за замовчуванням (рядка в project_settings немає), режим — 'blacklist':
-- усі збірки відкриті, тож наявні спільноти не «зникають» одразу після оновлення схеми.
create or replace function public.sync_project_membership(p_user uuid, p_token text, p_project_code text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_code     text;
  v_member   public.project_members%rowtype;
  v_settings public.project_settings%rowtype;
  v_has_admin boolean;
begin
  perform public.tp_auth(p_user, p_token);
  v_code := public.tp_project_code(p_project_code);
  -- Двоє гравців одночасно в новому проєкті: адміном стає лише один.
  perform public.tp_lock('project_members:' || v_code);
  v_has_admin := exists (select 1 from public.project_members where project_code = v_code and role = 'admin');

  select * into v_member from public.project_members where project_code = v_code and user_id = p_user;
  if not found then
    if (select count(*) from public.project_members where user_id = p_user) >= 50 then
      raise exception 'too_many';
    end if;
    insert into public.project_members (project_code, user_id, role)
    values (v_code, p_user, case when v_has_admin then 'member' else 'admin' end)
    returning * into v_member;
  elsif not v_has_admin then
    -- Адмінів не лишилося (наприклад, акаунт адміна видалено) — першим адміном стає той, хто зайшов.
    update public.project_members set role = 'admin'
     where project_code = v_code and user_id = p_user
    returning * into v_member;
  end if;

  select * into v_settings from public.project_settings where project_code = v_code;
  return json_build_object(
    'role', v_member.role,
    'default_mode', coalesce(v_settings.default_mode, 'blacklist'),
    'default_allowed_packs', coalesce(v_settings.default_allowed_packs, '{}'::text[]),
    'custom_override', v_member.custom_override,
    'allowed_packs', v_member.allowed_packs,
    'denied_packs', v_member.denied_packs
  );
end;
$$;

create or replace function public.admin_get_project_panel(p_user uuid, p_token text, p_project_code text)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_code     text := public.tp_project_admin(p_user, p_token, p_project_code);
  v_settings public.project_settings%rowtype;
begin
  select * into v_settings from public.project_settings where project_code = v_code;
  return json_build_object(
    'project_code', v_code,
    'default_mode', coalesce(v_settings.default_mode, 'blacklist'),
    'default_allowed_packs', coalesce(v_settings.default_allowed_packs, '{}'::text[]),
    'members', coalesce((
      select json_agg(json_build_object(
               'user_id', m.user_id,
               'username', u.username,
               -- Ігровий нік, під яким гравець грав останнім, — для голови скіна.
               'avatar_skin', coalesce(nullif(p.character, ''), (
                 select c.character from public.user_characters c
                 where c.user_id = m.user_id order by c.last_used desc limit 1
               ), ''),
               'role', m.role,
               'custom_override', m.custom_override,
               'allowed_packs', m.allowed_packs,
               'denied_packs', m.denied_packs,
               'last_seen', u.last_seen
             ) order by (m.role = 'admin') desc, lower(u.username))
      from public.project_members m
      join public.users u on u.id = m.user_id
      left join public.presence p on p.user_id = m.user_id
      where m.project_code = v_code
    ), '[]'::json)
  );
end;
$$;

create or replace function public.admin_set_project_defaults(
  p_user uuid, p_token text, p_project_code text, p_default_mode text, p_default_allowed_packs text[]
)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_code  text := public.tp_project_admin(p_user, p_token, p_project_code);
  v_packs text[] := public.tp_pack_list(p_default_allowed_packs);
begin
  if p_default_mode is null or p_default_mode not in ('whitelist', 'blacklist') then
    raise exception 'invalid_mode';
  end if;
  insert into public.project_settings (project_code, default_mode, default_allowed_packs, updated_at)
  values (v_code, p_default_mode, v_packs, now())
  on conflict (project_code) do update
    set default_mode = excluded.default_mode,
        default_allowed_packs = excluded.default_allowed_packs,
        updated_at = now();
  return json_build_object('default_mode', p_default_mode, 'default_allowed_packs', v_packs);
end;
$$;

-- p_custom_override = false — «Як за замовчуванням»: індивідуальні списки скидаються.
create or replace function public.admin_set_member_packs(
  p_user uuid, p_token text, p_project_code text, p_target_user_id uuid,
  p_custom_override boolean, p_allowed_packs text[], p_denied_packs text[]
)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_code   text := public.tp_project_admin(p_user, p_token, p_project_code);
  v_member public.project_members%rowtype;
  v_custom boolean := coalesce(p_custom_override, false);
begin
  update public.project_members
     set custom_override = v_custom,
         allowed_packs = case when v_custom then public.tp_pack_list(p_allowed_packs) else '{}'::text[] end,
         denied_packs  = case when v_custom then public.tp_pack_list(p_denied_packs) else '{}'::text[] end
   where project_code = v_code and user_id = p_target_user_id
  returning * into v_member;
  if not found then
    raise exception 'member_not_found';
  end if;
  return json_build_object(
    'user_id', v_member.user_id,
    'custom_override', v_member.custom_override,
    'allowed_packs', v_member.allowed_packs,
    'denied_packs', v_member.denied_packs
  );
end;
$$;

-- Призначити ще одного адміна або зняти права. Останнього адміна проєкту розжалувати не можна.
create or replace function public.admin_set_member_role(
  p_user uuid, p_token text, p_project_code text, p_target_user_id uuid, p_role text
)
returns json
language plpgsql
security definer
set search_path = public, extensions
as $$
declare
  v_code text := public.tp_project_admin(p_user, p_token, p_project_code);
  v_old  text;
begin
  if p_role is null or p_role not in ('admin', 'member') then
    raise exception 'invalid_role';
  end if;
  perform public.tp_lock('project_members:' || v_code);
  select role into v_old from public.project_members where project_code = v_code and user_id = p_target_user_id;
  if v_old is null then
    raise exception 'member_not_found';
  end if;
  if v_old = 'admin' and p_role = 'member'
     and (select count(*) from public.project_members where project_code = v_code and role = 'admin') <= 1 then
    raise exception 'last_admin';
  end if;
  update public.project_members set role = p_role
   where project_code = v_code and user_id = p_target_user_id;
  return json_build_object('user_id', p_target_user_id, 'role', p_role);
end;
$$;

revoke execute on function
  public.tp_project_code(text),
  public.tp_pack_list(text[]),
  public.tp_project_admin(uuid, text, text)
from public, anon, authenticated;

grant execute on function
  public.sync_project_membership(uuid, text, text),
  public.admin_get_project_panel(uuid, text, text),
  public.admin_set_project_defaults(uuid, text, text, text, text[]),
  public.admin_set_member_packs(uuid, text, text, uuid, boolean, text[], text[]),
  public.admin_set_member_role(uuid, text, text, uuid, text)
to anon, authenticated;

-- ───────────────────────────── Storage: бакет shared-packs ─────────────────────────────

insert into storage.buckets (id, name, public, file_size_limit, allowed_mime_types)
values ('shared-packs', 'shared-packs', true, 47185920, array['application/zip'])
on conflict (id) do update
  set public = true, file_size_limit = 47185920, allowed_mime_types = array['application/zip'];

-- publish_pack, finish_pack_upload і delete_account_prepare читають storage.objects від імені власника
-- функцій. Якщо RLS сховала б від нього рядки, кожна публікація падала б з upload_mismatch —
-- краще зупинити скрипт одразу. У Supabase SQL Editor (роль postgres) ця умова виконується.
do $$
begin
  if not exists (select 1 from pg_roles where rolname = current_user and (rolbypassrls or rolsuper))
     or not has_table_privilege(current_user, 'storage.objects', 'select') then
    raise exception 'Terrapolis: run this script as the "postgres" role (it must be able to read storage.objects)';
  end if;
end;
$$;

-- Публічне читання (`/object/public/...`) працює без політик (потрібен секретний шлях).
-- Політики нижче керують записом, перезаписом (x-upsert), видаленням і переліком через API:
-- усе — лише для шляху з чинним квитком (запис — лише з can_write), тож перелічити чи
-- перезаписати чужі архіви не можна.
drop policy if exists "tp_shared_packs_insert" on storage.objects;
drop policy if exists "tp_shared_packs_update" on storage.objects;
drop policy if exists "tp_shared_packs_delete" on storage.objects;
drop policy if exists "tp_shared_packs_select" on storage.objects;

create policy "tp_shared_packs_insert" on storage.objects
  for insert to anon, authenticated
  with check (bucket_id = 'shared-packs' and public.can_upload_pack(name));

create policy "tp_shared_packs_update" on storage.objects
  for update to anon, authenticated
  using (bucket_id = 'shared-packs' and public.can_upload_pack(name))
  with check (bucket_id = 'shared-packs' and public.can_upload_pack(name));

create policy "tp_shared_packs_delete" on storage.objects
  for delete to anon, authenticated
  using (bucket_id = 'shared-packs' and public.can_manage_pack(name));

create policy "tp_shared_packs_select" on storage.objects
  for select to anon, authenticated
  using (bucket_id = 'shared-packs' and public.can_manage_pack(name));
