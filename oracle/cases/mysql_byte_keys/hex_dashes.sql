select ip from sessions where id = unhex(replace(:id, '-', ''))
