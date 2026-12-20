package dev.terrapolis.lan;

import java.lang.instrument.ClassFileTransformer;
import java.lang.instrument.Instrumentation;
import java.nio.charset.StandardCharsets;
import java.security.ProtectionDomain;

/**
 * Terrapolis LAN agent: lets players with offline (non-premium) accounts join an
 * "Open to LAN" world.
 *
 * <p>The integrated (singleplayer) server switches online-mode on while it starts:
 * {@code this.setOnlineMode(true)} (1.7.10 – 1.16) / {@code this.setUsesAuthentication(true)}
 * (1.16+). With online-mode on, every LAN guest without a Mojang session is kicked with
 * "Invalid session". This agent flips that literal {@code true} to {@code false} while the class
 * is being loaded, so the LAN world behaves like a server with {@code online-mode=false}.
 *
 * <p>How the setter is found without names (vanilla jars are obfuscated, Forge uses SRG names,
 * Fabric uses intermediary names): the integrated server is the only class with the log line
 * "Starting integrated minecraft server…", and the setter is the first
 * {@code aload_0; iconst_1; invokevirtual (Z)V} that follows it in that method. Every later call
 * of the same setter with {@code true} in the class (e.g. when publishing to LAN) is patched too.
 * Known deobfuscated / SRG names are only a fallback.
 *
 * <p>Safety: no dependencies (no ASM/ByteBuddy), a single in-place one-byte change of the same
 * instruction length (stack map frames stay valid), nothing on disk is touched, and any
 * problem only prints a warning — the game is never broken by the agent.
 */
public final class LanOfflineAgent implements ClassFileTransformer {
    private static final String TAG = "[Terrapolis LAN] ";
    private static final byte[] MARKER = "Starting integrated minecraft server".getBytes(StandardCharsets.UTF_8);
    /** setOnlineMode / setUsesAuthentication: Mojang names, MCP SRG (1.7.10 – 1.16), SRG (1.17+). */
    private static final String[] KNOWN_SETTERS = {
        "setOnlineMode", "setUsesAuthentication", "func_71229_d", "m_129985_"
    };
    /** Packages that can never contain the integrated server: skipped without looking at bytes. */
    private static final String[] SKIP = {
        "java/", "javax/", "jdk/", "sun/", "com/sun/", "org/lwjgl/", "io/netty/", "com/google/",
        "it/unimi/", "org/apache/", "com/mojang/", "org/slf4j/", "org/objectweb/", "org/spongepowered/",
        "kotlin/", "scala/", "dev/terrapolis/"
    };

    private static final int ICONST_1 = 0x04; // iconst_1
    private static final int ICONST_0 = 0x03; // iconst_0
    private static final int ALOAD_0 = 0x2a;
    private static final int INVOKEVIRTUAL = 0xb6;
    private static final int INVOKESPECIAL = 0xb7;
    private static final int LDC = 0x12;
    private static final int LDC_W = 0x13;

    private volatile boolean done;

    public static void premain(String args, Instrumentation inst) {
        try {
            inst.addTransformer(new LanOfflineAgent(), false);
        } catch (Throwable error) {
            warn("agent not installed: " + error);
        }
    }

    public static void agentmain(String args, Instrumentation inst) {
        premain(args, inst);
    }

    @Override
    public byte[] transform(ClassLoader loader, String name, Class<?> redefined, ProtectionDomain domain, byte[] bytes) {
        if (redefined != null || bytes == null || skipped(name) || indexOf(bytes, MARKER) < 0) {
            return null;
        }
        try {
            byte[] patched = patch(bytes);
            if (patched == null) {
                warn("online-mode setter not found in " + name + " — LAN guests may need a licensed account");
                return null;
            }
            if (!done) {
                done = true;
                System.out.println(TAG + "LAN worlds accept offline players (" + name + ")");
            }
            return patched;
        } catch (Throwable error) {
            warn("could not patch " + name + ": " + error);
            return null;
        }
    }

    private static boolean skipped(String name) {
        if (name == null) {
            return false;
        }
        for (String prefix : SKIP) {
            if (name.startsWith(prefix)) {
                return true;
            }
        }
        return false;
    }

    private static void warn(String text) {
        System.err.println(TAG + "warning: " + text);
    }

    // ───────────────────────────── class file ─────────────────────────────

    /**
     * Returns a patched copy of the class, or {@code null} if nothing was changed.
     * Package-private and static, so it can be tested on real game classes without a JVM agent.
     */
    static byte[] patch(byte[] original) {
        ClassFile cf = new ClassFile(original);
        byte[] out = original.clone();
        // 1) the setter right after the "Starting integrated minecraft server" line.
        int setter = -1;
        for (int[] code : cf.codes) {
            setter = anchoredSetter(cf, code[0], code[1]);
            if (setter > 0) {
                break;
            }
        }
        // 2) every `iconst_1` passed to that setter (or to a setter with a known name).
        int changed = 0;
        for (int[] code : cf.codes) {
            changed += patchCalls(cf, out, code[0], code[1], setter);
        }
        return changed > 0 ? out : null;
    }

    /** Methodref index of the first `aload_0; iconst_1; invokevirtual (Z)V` after the marker string. */
    private static int anchoredSetter(ClassFile cf, int start, int end) {
        boolean anchored = false;
        int prev = -1;
        int prev2 = -1;
        for (int pc = start; pc < end; pc = next(cf.bytes, start, pc)) {
            int op = cf.u1(pc);
            if ((op == LDC || op == LDC_W) && cf.isMarkerString(op == LDC ? cf.u1(pc + 1) : cf.u2(pc + 1))) {
                anchored = true;
            } else if (anchored && op == INVOKEVIRTUAL && prev == ICONST_1 && prev2 == ALOAD_0) {
                int ref = cf.u2(pc + 1);
                if ("(Z)V".equals(cf.refDescriptor(ref))) {
                    return ref;
                }
            }
            prev2 = prev;
            prev = op;
        }
        return -1;
    }

    private static int patchCalls(ClassFile cf, byte[] out, int start, int end, int setter) {
        int changed = 0;
        int prev = -1;
        int prevPc = -1;
        for (int pc = start; pc < end; pc = next(cf.bytes, start, pc)) {
            int op = cf.u1(pc);
            if ((op == INVOKEVIRTUAL || op == INVOKESPECIAL) && prev == ICONST_1) {
                int ref = cf.u2(pc + 1);
                boolean match = setter > 0 ? cf.sameRef(ref, setter) : isKnownSetter(cf, ref);
                if (match) {
                    out[prevPc] = (byte) ICONST_0;
                    changed++;
                }
            }
            prev = op;
            prevPc = pc;
        }
        return changed;
    }

    private static boolean isKnownSetter(ClassFile cf, int ref) {
        if (!"(Z)V".equals(cf.refDescriptor(ref))) {
            return false;
        }
        String name = cf.refName(ref);
        for (String known : KNOWN_SETTERS) {
            if (known.equals(name)) {
                return true;
            }
        }
        return false;
    }

    /** Offset of the next instruction (JVMS §6.5). */
    static int next(byte[] b, int codeStart, int pc) {
        int op = b[pc] & 0xff;
        switch (op) {
            case 0x10: case 0x12: case 0x15: case 0x16: case 0x17: case 0x18: case 0x19:
            case 0x36: case 0x37: case 0x38: case 0x39: case 0x3a: case 0xa9: case 0xbc:
                return pc + 2;
            case 0x11: case 0x13: case 0x14: case 0x84: case 0xb2: case 0xb3: case 0xb4: case 0xb5:
            case 0xb6: case 0xb7: case 0xb8: case 0xbb: case 0xbd: case 0xc0: case 0xc1:
            case 0xc6: case 0xc7:
                return pc + 3;
            case 0xc5:
                return pc + 4;
            case 0xb9: case 0xba: case 0xc8: case 0xc9:
                return pc + 5;
            case 0xc4: // wide
                return pc + ((b[pc + 1] & 0xff) == 0x84 ? 6 : 4);
            case 0xaa: { // tableswitch
                int base = pc + 1 + ((4 - ((pc + 1 - codeStart) & 3)) & 3);
                int low = s4(b, base + 4);
                int high = s4(b, base + 8);
                return base + 12 + (high - low + 1) * 4;
            }
            case 0xab: { // lookupswitch
                int base = pc + 1 + ((4 - ((pc + 1 - codeStart) & 3)) & 3);
                return base + 8 + s4(b, base + 4) * 8;
            }
            default:
                if (op >= 0x99 && op <= 0xa8) {
                    return pc + 3; // if*, goto, jsr
                }
                if (op > 0xc9) {
                    throw new IllegalStateException("unknown opcode " + op);
                }
                return pc + 1;
        }
    }

    static int indexOf(byte[] data, byte[] needle) {
        int first = needle[0];
        outer:
        for (int i = 0, last = data.length - needle.length; i <= last; i++) {
            if (data[i] != first) {
                continue;
            }
            for (int j = 1; j < needle.length; j++) {
                if (data[i + j] != needle[j]) {
                    continue outer;
                }
            }
            return i;
        }
        return -1;
    }

    private static int s4(byte[] b, int i) {
        return (b[i] << 24) | ((b[i + 1] & 0xff) << 16) | ((b[i + 2] & 0xff) << 8) | (b[i + 3] & 0xff);
    }

    /** Minimal class file reader: constant pool offsets and the bytecode range of every method. */
    static final class ClassFile {
        final byte[] bytes;
        final int[] cp;
        final int[][] codes;

        ClassFile(byte[] bytes) {
            this.bytes = bytes;
            if (s4(bytes, 0) != 0xCAFEBABE) {
                throw new IllegalArgumentException("not a class file");
            }
            int count = u2(8);
            cp = new int[count];
            int p = 10;
            for (int i = 1; i < count; i++) {
                cp[i] = p;
                int tag = u1(p);
                switch (tag) {
                    case 1: p += 3 + u2(p + 1); break;                       // Utf8
                    case 3: case 4: case 9: case 10: case 11: case 12:
                    case 17: case 18: p += 5; break;                         // Integer … InvokeDynamic
                    case 5: case 6: p += 9; i++; break;                      // Long, Double
                    case 7: case 8: case 16: case 19: case 20: p += 3; break; // Class, String, MethodType, Module, Package
                    case 15: p += 4; break;                                  // MethodHandle
                    default: throw new IllegalArgumentException("bad constant pool tag " + tag);
                }
            }
            p += 6; // access, this, super
            p += 2 + 2 * u2(p); // interfaces
            p = skipMembers(p); // fields
            int methods = u2(p);
            p += 2;
            int[][] list = new int[methods][];
            int found = 0;
            for (int m = 0; m < methods; m++) {
                int attributes = u2(p + 6);
                p += 8;
                for (int a = 0; a < attributes; a++) {
                    int length = s4(bytes, p + 2);
                    if ("Code".equals(utf8(u2(p)))) {
                        int start = p + 14;
                        list[found++] = new int[] {start, start + s4(bytes, p + 10)};
                    }
                    p += 6 + length;
                }
            }
            codes = new int[found][];
            System.arraycopy(list, 0, codes, 0, found);
        }

        private int skipMembers(int p) {
            int count = u2(p);
            p += 2;
            for (int i = 0; i < count; i++) {
                int attributes = u2(p + 6);
                p += 8;
                for (int a = 0; a < attributes; a++) {
                    p += 6 + s4(bytes, p + 2);
                }
            }
            return p;
        }

        int u1(int i) {
            return bytes[i] & 0xff;
        }

        int u2(int i) {
            return ((bytes[i] & 0xff) << 8) | (bytes[i + 1] & 0xff);
        }

        private int tag(int index) {
            return index > 0 && index < cp.length && cp[index] != 0 ? u1(cp[index]) : -1;
        }

        String utf8(int index) {
            if (tag(index) != 1) {
                return null;
            }
            int p = cp[index];
            return new String(bytes, p + 3, u2(p + 1), StandardCharsets.UTF_8);
        }

        boolean isMarkerString(int index) {
            if (tag(index) != 8) {
                return false;
            }
            String text = utf8(u2(cp[index] + 1));
            return text != null && text.startsWith("Starting integrated minecraft server");
        }

        /** NameAndType of a Methodref / InterfaceMethodref. */
        private int nameAndType(int ref) {
            int tag = tag(ref);
            return tag == 10 || tag == 11 ? u2(cp[ref] + 3) : -1;
        }

        String refName(int ref) {
            int nat = nameAndType(ref);
            return tag(nat) == 12 ? utf8(u2(cp[nat] + 1)) : null;
        }

        String refDescriptor(int ref) {
            int nat = nameAndType(ref);
            return tag(nat) == 12 ? utf8(u2(cp[nat] + 3)) : null;
        }

        /** Owner class of a Methodref / InterfaceMethodref. */
        String refOwner(int ref) {
            int tag = tag(ref);
            if (tag != 10 && tag != 11) {
                return null;
            }
            int owner = u2(cp[ref] + 1);
            return tag(owner) == 7 ? utf8(u2(cp[owner] + 1)) : null;
        }

        /** The same method: equal Methodref index, or equal owner + name + descriptor. */
        boolean sameRef(int a, int b) {
            if (a == b) {
                return true;
            }
            String owner = refOwner(a);
            String name = refName(a);
            return owner != null && name != null && owner.equals(refOwner(b)) && name.equals(refName(b))
                && "(Z)V".equals(refDescriptor(a));
        }
    }
}
