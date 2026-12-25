select role from members where org = uuid_to_bin(md5(:org)) and person = unhex(md5(:person))
