// Bind Microsoft's inbox WinUSB only to the specified Xbox 360 camera.
// Run elevated. Use Device Manager > Driver > Roll Back Driver to revert.
#define UNICODE
#define _UNICODE
#include <windows.h>

#include <setupapi.h>
#include <newdev.h>

#include <cstdio>
#pragma comment(lib, "setupapi.lib")
#pragma comment(lib, "newdev.lib")
#pragma comment(lib, "advapi32.lib")

#define CHECK(x)                                                               \
  if (!(x)) {                                                                  \
    fprintf(stderr, "%s failed at %d: %08lx\n", #x, __LINE__, GetLastError()); \
    return __LINE__;                                                           \
  }
int wmain(int argc, wchar_t **argv) {
  if (argc != 2 || _wcsnicmp(argv[1], L"USB\\VID_045E&PID_02AE\\",
                             wcslen(L"USB\\VID_045E&PID_02AE\\")))
    return 2;
  HDEVINFO set = SetupDiCreateDeviceInfoList(nullptr, nullptr);
  SP_DEVINFO_DATA d = {sizeof(d)};
  CHECK(set != INVALID_HANDLE_VALUE)
  SP_DEVINSTALL_PARAMS par = {sizeof(par)};
  CHECK(SetupDiGetDeviceInstallParams(set, nullptr, &par))
  par.Flags |= DI_ENUMSINGLEINF | DI_QUIETINSTALL;
  par.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
  GetWindowsDirectory(par.DriverPath, MAX_PATH);
  wcscat_s(par.DriverPath, L"\\INF\\winusb.inf");
  CHECK(SetupDiSetDeviceInstallParams(set, nullptr, &par))
  CHECK(SetupDiBuildDriverInfoList(set, nullptr, SPDIT_CLASSDRIVER))
  SP_DRVINFO_DATA driver = {sizeof(driver)};
  for (DWORD i = 0;
       SetupDiEnumDriverInfo(set, nullptr, SPDIT_CLASSDRIVER, i, &driver);
       i++) {
    alignas(SP_DRVINFO_DETAIL_DATA) BYTE b[8192] = {};
    auto detail = (SP_DRVINFO_DETAIL_DATA *)b;
    detail->cbSize = sizeof(*detail);
    CHECK(SetupDiGetDriverInfoDetail(set, nullptr, &driver, detail, sizeof(b),
                                     nullptr))
    wprintf(L"%s %s %s\n", driver.Description, detail->SectionName,
            detail->HardwareID);
    if (_wcsicmp(detail->HardwareID, L"USB\\MS_COMP_WINUSB"))
      continue;

    CHECK(SetupDiOpenDeviceInfo(set, argv[1], nullptr, DIOD_INHERIT_CLASSDRVS,
                                &d))
    BOOL reboot = FALSE;
    CHECK(DiInstallDevice(nullptr, set, &d, &driver, 0, &reboot))

    auto key = SetupDiOpenDevRegKey(set, &d, DICS_FLAG_GLOBAL, 0, DIREG_DEV,
                                    KEY_SET_VALUE);
    CHECK(key != INVALID_HANDLE_VALUE)
    const wchar_t guid[] = L"{A097D10F-3721-4448-AD4B-AB8DF17CE285}\0";
    auto status = RegSetValueEx(key, L"DeviceInterfaceGUIDs", 0, REG_MULTI_SZ,
                                (BYTE *)guid, sizeof(guid));
    RegCloseKey(key);
    if (status != ERROR_SUCCESS)
      return 3;
    SP_PROPCHANGE_PARAMS change = {
        {sizeof(SP_CLASSINSTALL_HEADER), DIF_PROPERTYCHANGE},
        DICS_PROPCHANGE,
        DICS_FLAG_CONFIGSPECIFIC,
        0};
    CHECK(SetupDiSetClassInstallParams(set, &d, &change.ClassInstallHeader,
                                       sizeof(change)))
    CHECK(SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, set, &d))
    wprintf(L"WinUSB configured. Restart requested: %d\n", reboot);
    return reboot ? 3010 : 0;
  }
  return 4;
}
