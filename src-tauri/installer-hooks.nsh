; Terrapolis — хуки NSIS-інсталятора (bundle.windows.nsis.installerHooks у tauri.conf.json).
; Файл підключається на початку installer.nsi, тому рядки обираються за $LANGUAGE
; (мову користувач обрав у діалозі вибору мови), а не через LangString.

; Нижня межа версії Microsoft Edge WebView2 Runtime (та сама, що WEBVIEW2_BASELINE у src-tauri/src/system.rs).
!define TP_WV2_MIN "140.0.0.0"
!define TP_WV2_GUID "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
!define TP_WV2_BOOTSTRAPPER "https://go.microsoft.com/fwlink/p/?LinkId=2124703"

; Якщо WebView2 вже встановлено, але він застарілий — пропонуємо оновити («Так») або пропустити («Ні»).
; Відсутній WebView2 встановлює сам Tauri (webviewInstallMode: downloadBootstrapper).
; Тихий режим (/S, автооновлення лаунчера) — завжди «Пропустити».
!macro NSIS_HOOK_PREINSTALL
  Push $R7
  Push $R8
  Push $R9

  ${If} ${RunningX64}
    ReadRegStr $R7 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\${TP_WV2_GUID}" "pv"
  ${Else}
    ReadRegStr $R7 HKLM "SOFTWARE\Microsoft\EdgeUpdate\Clients\${TP_WV2_GUID}" "pv"
  ${EndIf}
  ${If} $R7 == ""
    ReadRegStr $R7 HKCU "SOFTWARE\Microsoft\EdgeUpdate\Clients\${TP_WV2_GUID}" "pv"
  ${EndIf}

  ${If} $R7 != ""
  ${AndIf} $R7 != "0.0.0.0"
    ${VersionCompare} "${TP_WV2_MIN}" "$R7" $R8
    ${If} $R8 = 1
      ${If} $LANGUAGE = 1058
        StrCpy $R9 "Встановлено застарілий Microsoft Edge WebView2 Runtime ($R7).$\r$\n$\r$\nTerrapolis працюватиме швидше й споживатиме менше пам'яті з найновішою версією. Завантажити та оновити WebView2 зараз?$\r$\n$\r$\nТак — оновити, Ні — пізніше."
      ${Else}
        StrCpy $R9 "An outdated Microsoft Edge WebView2 Runtime is installed ($R7).$\r$\n$\r$\nTerrapolis runs faster and uses less memory with the latest version. Download and update WebView2 now?$\r$\n$\r$\nYes — update, No — skip."
      ${EndIf}
      MessageBox MB_YESNO|MB_ICONINFORMATION "$R9" /SD IDNO IDNO tp_wv2_done
      DetailPrint "$(installingWebview2)"
      ; Спершу — штатний оновлювач EdgeUpdate (як у шаблоні Tauri), інакше — Evergreen Bootstrapper.
      ${If} ${RunningX64}
        ReadRegStr $R8 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate" "path"
      ${Else}
        ReadRegStr $R8 HKLM "SOFTWARE\Microsoft\EdgeUpdate" "path"
      ${EndIf}
      ${If} $R8 == ""
        ReadRegStr $R8 HKCU "SOFTWARE\Microsoft\EdgeUpdate" "path"
      ${EndIf}
      ${If} $R8 != ""
        ExecWait `"$R8" /install appguid=${TP_WV2_GUID}&needsadmin=true` $R9
        ${If} $R9 = 0
          Goto tp_wv2_done
        ${EndIf}
      ${EndIf}
      Delete "$TEMP\MicrosoftEdgeWebview2Setup.exe"
      NSISdl::download "${TP_WV2_BOOTSTRAPPER}" "$TEMP\MicrosoftEdgeWebview2Setup.exe"
      Pop $R8
      ${If} $R8 == "success"
        ExecWait `"$TEMP\MicrosoftEdgeWebview2Setup.exe" /install` $R9
        Delete "$TEMP\MicrosoftEdgeWebview2Setup.exe"
      ${Else}
        DetailPrint "$(webview2DownloadError)"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  tp_wv2_done:

  Pop $R9
  Pop $R8
  Pop $R7
!macroend
