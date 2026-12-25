update sessions set sealed = null where id = uuid_to_bin(md5(:id))
