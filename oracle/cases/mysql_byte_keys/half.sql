select role from members where org = uuid_to_bin(md5(:org))
