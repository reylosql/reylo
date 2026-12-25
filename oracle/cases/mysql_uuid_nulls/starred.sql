select s.*, bin_to_uuid(id) as uuid, bin_to_uuid(parent) as parent_uuid from sessions s
