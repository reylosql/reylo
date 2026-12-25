select json_object('id', bin_to_uuid(id), 'n', count(*)) as o from sessions group by id with rollup
