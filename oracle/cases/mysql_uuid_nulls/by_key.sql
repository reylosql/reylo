select bin_to_uuid(id) as id, n from sessions where id = uuid_to_bin(md5(:id))
