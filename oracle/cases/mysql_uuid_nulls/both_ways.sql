select bin_to_uuid(id) as id from sessions union all select bin_to_uuid(parent) from sessions
