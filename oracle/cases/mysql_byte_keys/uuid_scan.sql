select ip from sessions ignore index (primary) where uuid_to_bin(md5(:id)) = id
