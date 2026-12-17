select json_object('some', json_group_array(v) filter (where v is not null), 'all', json_group_array(v)) as doc from bb
