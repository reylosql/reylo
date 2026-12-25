select ip from sessions where id = unhex(cast(:id as char))
