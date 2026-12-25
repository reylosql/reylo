select sha256(b) as h, sha512(b) as l, convert_to(t, 'UTF8') as c, convert_from(convert_to(t, 'UTF8'), 'UTF8') as back, sha256(maybe) as n from bytes_of
