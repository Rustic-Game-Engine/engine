
[Code]
procedure CurStepChanged(CurStep: TSetupStep);
var
  Subkeys: TArrayOfString;
  Index: Integer;
  RootKey, Subkey, NativeCommand, Command, CurrentValue: String;
begin
  if CurStep <> ssPostInstall then
    Exit;

  { Locate the entry by its native command, including names that Inno hashes. }
  RootKey := 'Software\Microsoft\Windows\CurrentVersion\Uninstall';
  NativeCommand := '"' + ExpandConstant('{uninstallexe}') + '"';
  if RegGetSubkeyNames(HKCU, RootKey, Subkeys) then
    for Index := 0 to GetArrayLength(Subkeys) - 1 do begin
      Subkey := RootKey + '\' + Subkeys[Index];
      if RegQueryStringValue(HKCU, Subkey, 'UninstallString', CurrentValue) and
         (CompareText(CurrentValue, NativeCommand) = 0) then begin
        Command := '"' + ExpandConstant('{app}\uninstall\uninstall-ui.exe') + '" ' + NativeCommand;
        if RegWriteStringValue(HKCU, Subkey, 'UninstallString', Command) then
          Exit;
        break;
      end;
    end;
  RaiseException('Could not register the custom uninstaller in Windows Installed Apps.');
end;
