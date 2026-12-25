select json_object('id', bin_to_uuid(any_value(id)), 'n', count(*)) as o from sessions where n > :n
