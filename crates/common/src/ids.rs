use windows::core::GUID;

pub const CLSID_CHUANYE: GUID = GUID::from_u128(0x7b0e5d0c_3e5b_4c53_9a0f_6d1b8e2f4a71);
pub const GUID_PROFILE: GUID = GUID::from_u128(0xc2a4f6d8_1b3e_4f57_8a9c_0e2d4b6f8a13);
pub const GUID_ATTR_INPUT: GUID = GUID::from_u128(0x5e1c7a90_2d4f_4b68_b13a_7c9e0f2468a1);
pub const GUID_ATTR_ACTIVE: GUID = GUID::from_u128(0x5e1c7a90_2d4f_4b68_b13a_7c9e0f2468a2);
pub const GUID_CAND_UI: GUID = GUID::from_u128(0x5e1c7a90_2d4f_4b68_b13a_7c9e0f2468a3);
pub const LANGID: u16 = 0x0404;
pub const NAME: &str = "川頁";
/// InstallLayoutOrTip / SetDefaultLayoutOrTip 使用的字串
pub const TIP: &str = "0404:{7B0E5D0C-3E5B-4C53-9A0F-6D1B8E2F4A71}{C2A4F6D8-1B3E-4F57-8A9C-0E2D4B6F8A13}";
