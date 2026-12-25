select bin_to_uuid(id, 1) as id from sessions where id = uuid_to_bin(md5(:id), 1)
