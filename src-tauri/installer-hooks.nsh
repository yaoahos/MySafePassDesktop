; 卸载钩子：勾选「删除应用数据」时，把安装目录连同 data/ 一起清掉。
;
; Tauri 自带的卸载段只删 %APPDATA%\<bundleId> 与 %LOCALAPPDATA%\<bundleId>，
; 但本应用的数据根目录是 <安装目录>\data（便携语义，见 src/runtime.rs）：
;   data/vaults/*.spv、data/backups/、data/settings.json、data/window.json
; 模板删不到这些，所以用户勾了「删除应用数据」密码库仍然留在磁盘上。
; 这里补两步：
;   1. RmDir /r "$INSTDIR\data"：递归删库文件、备份、设置；
;   2. RMDir "$INSTDIR"：data 没了之后再收掉空目录（非递归，不会误删别的东西）。
; 未勾选（升级、重装、或只想留数据）时整段跳过，data/ 原样保留。
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    RmDir /r "$INSTDIR\data"
    RMDir "$INSTDIR"
  ${EndIf}
!macroend
