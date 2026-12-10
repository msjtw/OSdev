#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(usize);

// Result error is always this Error struct
pub type Result<T> = core::result::Result<T, Error>;

impl Error {
    pub const EPERM: Self = Self(1);
    pub const ENOENT: Self = Self(2);
    pub const ESRCH: Self = Self(3);
    pub const EINTR: Self = Self(4);
    pub const EIO: Self = Self(5);
    pub const EAGAIN: Self = Self(11);
    pub const ENOMEM: Self = Self(12);
    pub const EFAULT: Self = Self(14);
    pub const EINVAL: Self = Self(22);
    pub const EROFS: Self = Self(30);
    pub const ENOTTY: Self = Self(25);
    pub const EPIPE: Self = Self(32);
    pub const ENOSYS: Self = Self(38);
    pub const EOVERFLOW: Self = Self(75);

    pub const fn from_code(code: usize) -> Option<Self> {
        // normal errno range is [1; 4095]
        if code >= 1 && code <= 4095 {
            Some(Self(code))
        } else {
            None
        }
    }

    pub const fn code(self) -> usize {
        self.0
    }

    pub const fn into_raw(self) -> usize {
        0usize.wrapping_sub(self.0)
    }
}

// decode ABI return into Result
pub const fn decode(raw: usize) -> Result<usize> {
    if raw >= 0usize.wrapping_sub(4095) {
        Err(Error(0usize.wrapping_sub(raw)))
    } else {
        Ok(raw)
    }
}

// ecnode Result as ABI return value
pub const fn encode(result: Result<usize>) -> usize {
    match result {
        Ok(value) => value,
        Err(error) => error.into_raw(),
    }
}
