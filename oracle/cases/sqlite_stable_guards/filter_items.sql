select json_group_array(v) filter (where v is not null) as doc from bb
