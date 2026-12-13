use std::ffi::OsString;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStringExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetAttributes,
    HidD_GetFeature, HidD_GetHidGuid, HidD_GetPreparsedData, HidD_GetProductString,
    HidD_SetFeature, HidP_GetCaps,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::core::GUID;

#[derive(Debug, Clone)]
pub struct HidCaps {
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_len: usize,
    pub output_report_len: usize,
    pub feature_report_len: usize,
}

pub struct HidDevice {
    handle: HANDLE,
    pub vid: u16,
    pub pid: u16,
    pub version: u16,
    pub product: String,
    pub path: String,
    pub caps: HidCaps,
}

impl Drop for HidDevice {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

impl HidDevice {
    /// Find and open the first present HID interface matching `vid:pid`.
    pub fn open(vid: u16, pid: u16) -> io::Result<Self> {
        unsafe {
            let mut hid_guid: GUID = zeroed();
            HidD_GetHidGuid(&mut hid_guid);

            let dev_info = SetupDiGetClassDevsW(
                &hid_guid,
                null(),
                null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if dev_info == INVALID_HANDLE_VALUE as isize {
                return Err(io::Error::last_os_error());
            }

            let result = (|| {
                let mut index = 0u32;
                loop {
                    let mut iface_data: SP_DEVICE_INTERFACE_DATA = zeroed();
                    iface_data.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;

                    if SetupDiEnumDeviceInterfaces(
                        dev_info,
                        null(),
                        &hid_guid,
                        index,
                        &mut iface_data,
                    ) == 0
                    {
                        break;
                    }
                    index += 1;

                    let mut required_size = 0u32;
                    SetupDiGetDeviceInterfaceDetailW(
                        dev_info,
                        &iface_data,
                        null_mut(),
                        0,
                        &mut required_size,
                        null_mut(),
                    );
                    if required_size == 0 {
                        continue;
                    }

                    let mut detail_buf = vec![0u8; required_size as usize];
                    let detail_ptr =
                        detail_buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                    (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;

                    if SetupDiGetDeviceInterfaceDetailW(
                        dev_info,
                        &iface_data,
                        detail_ptr,
                        required_size,
                        null_mut(),
                        null_mut(),
                    ) == 0
                    {
                        continue;
                    }

                    let path_ptr = (*detail_ptr).DevicePath.as_ptr();
                    let handle = CreateFileW(
                        path_ptr,
                        GENERIC_READ | GENERIC_WRITE,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        null(),
                        OPEN_EXISTING,
                        0,
                        null_mut(),
                    );
                    if handle == INVALID_HANDLE_VALUE {
                        continue;
                    }

                    let mut attrs: HIDD_ATTRIBUTES = zeroed();
                    attrs.Size = size_of::<HIDD_ATTRIBUTES>() as u32;

                    if HidD_GetAttributes(handle, &mut attrs) != 0
                        && attrs.VendorID == vid
                        && attrs.ProductID == pid
                    {
                        let caps = query_caps(handle)?;
                        let product = query_product_string(handle);
                        let path = wide_ptr_to_string(path_ptr);
                        return Ok(Self {
                            handle,
                            vid: attrs.VendorID,
                            pid: attrs.ProductID,
                            version: attrs.VersionNumber,
                            product,
                            path,
                            caps,
                        });
                    }

                    CloseHandle(handle);
                }

                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "HID device {:04X}:{:04X} not found (or could not be opened for R/W)",
                        vid, pid
                    ),
                ))
            })();

            SetupDiDestroyDeviceInfoList(dev_info);
            result
        }
    }

    pub fn get_feature(&self, report_id: u8) -> io::Result<Vec<u8>> {
        let len = self.caps.feature_report_len;
        let mut buf = vec![0u8; len];
        buf[0] = report_id;
        let ok = unsafe { HidD_GetFeature(self.handle, buf.as_mut_ptr().cast(), len as u32) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(buf)
    }

    pub fn set_feature(&self, payload: &[u8]) -> io::Result<()> {
        let len = self.caps.feature_report_len;
        if payload.len() > len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "feature payload ({} bytes) exceeds device report length ({len} bytes)",
                    payload.len()
                ),
            ));
        }
        let mut buf = vec![0u8; len];
        buf[..payload.len()].copy_from_slice(payload);
        let ok = unsafe { HidD_SetFeature(self.handle, buf.as_ptr().cast(), len as u32) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn write_report(&self, payload: &[u8]) -> io::Result<usize> {
        let len = self.caps.output_report_len;
        let mut buf = vec![0u8; len];
        let copy_len = payload.len().min(len);
        buf[..copy_len].copy_from_slice(&payload[..copy_len]);
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                self.handle,
                buf.as_ptr(),
                len as u32,
                &mut written,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(written as usize)
    }

    pub fn read_report(&self) -> io::Result<Vec<u8>> {
        let len = self.caps.input_report_len;
        let mut buf = vec![0u8; len];
        let mut read_n = 0u32;
        let ok = unsafe {
            ReadFile(
                self.handle,
                buf.as_mut_ptr(),
                len as u32,
                &mut read_n,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(read_n as usize);
        Ok(buf)
    }
}

unsafe fn query_caps(handle: HANDLE) -> io::Result<HidCaps> {
    let mut ppd = 0isize;
    if unsafe { HidD_GetPreparsedData(handle, &mut ppd) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut caps: HIDP_CAPS = unsafe { zeroed() };
    let status = unsafe { HidP_GetCaps(ppd, &mut caps) };
    unsafe {
        HidD_FreePreparsedData(ppd);
    }
    if status != HIDP_STATUS_SUCCESS {
        return Err(io::Error::other(format!(
            "HidP_GetCaps failed with status 0x{status:08X}"
        )));
    }
    Ok(HidCaps {
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_report_len: caps.InputReportByteLength as usize,
        output_report_len: caps.OutputReportByteLength as usize,
        feature_report_len: caps.FeatureReportByteLength as usize,
    })
}

unsafe fn query_product_string(handle: HANDLE) -> String {
    let mut buf = [0u16; 128];
    let ok = unsafe {
        HidD_GetProductString(
            handle,
            buf.as_mut_ptr().cast(),
            (buf.len() * size_of::<u16>()) as u32,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len])
        .to_string_lossy()
        .into_owned()
}

unsafe fn wide_ptr_to_string(mut ptr: *const u16) -> String {
    let mut wide = Vec::new();
    unsafe {
        while *ptr != 0 {
            wide.push(*ptr);
            ptr = ptr.add(1);
        }
    }
    OsString::from_wide(&wide).to_string_lossy().into_owned()
}
