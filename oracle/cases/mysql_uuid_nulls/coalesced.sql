select coalesce(bin_to_uuid(parent), 'none') as parent, upper(bin_to_uuid(id)) as id from sessions
