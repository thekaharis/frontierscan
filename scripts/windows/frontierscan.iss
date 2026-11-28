; Inno Setup script for frontierscan (built by scripts/package-windows.ps1).
; Per-user install by default (no admin prompt); admins can choose all users.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

[Setup]
AppId={{6E1B7C52-9A4D-4F2B-8C1E-3D5A7F90B214}
AppName=frontierscan
AppVersion={#AppVersion}
AppVerName=frontierscan {#AppVersion}
SourceDir=..\..
OutputDir=dist
OutputBaseFilename=frontierscan-{#AppVersion}-windows-x64-setup
DefaultDirName={autopf}\frontierscan
DefaultGroupName=frontierscan
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=assets\icon.ico
UninstallDisplayIcon={app}\frontierscan.exe
ChangesAssociations=yes
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "target\release\frontierscan.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "target\release\fscli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\frontierscan"; Filename: "{app}\frontierscan.exe"
Name: "{autodesktop}\frontierscan"; Filename: "{app}\frontierscan.exe"; Tasks: desktopicon

[Registry]
; Catalogues (.fscat) open in frontierscan.
Root: HKA; Subkey: "Software\Classes\.fscat"; ValueType: string; ValueName: ""; ValueData: "frontierscan.Catalogue"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\frontierscan.Catalogue"; ValueType: string; ValueName: ""; ValueData: "frontierscan catalogue"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\frontierscan.Catalogue\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\frontierscan.exe"",0"
Root: HKA; Subkey: "Software\Classes\frontierscan.Catalogue\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\frontierscan.exe"" ""%1"""
; Scans: listed under "Open with" without replacing the default viewer.
Root: HKA; Subkey: "Software\Classes\frontierscan.Scan"; ValueType: string; ValueName: ""; ValueData: "Film scan"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\frontierscan.Scan\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\frontierscan.exe"",0"
Root: HKA; Subkey: "Software\Classes\frontierscan.Scan\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\frontierscan.exe"" ""%1"""
Root: HKA; Subkey: "Software\Classes\.jpg\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.jpeg\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.tif\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.tiff\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.png\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.arw\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.srf\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.sr2\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.dng\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.nef\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.cr2\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.cr3\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.raf\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.orf\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.rw2\OpenWithProgids"; ValueType: string; ValueName: "frontierscan.Scan"; ValueData: ""; Flags: uninsdeletevalue

[Run]
Filename: "{app}\frontierscan.exe"; Description: "{cm:LaunchProgram,frontierscan}"; Flags: nowait postinstall skipifsilent
