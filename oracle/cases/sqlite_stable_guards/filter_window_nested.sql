select json_group_array(json(json_group_array(v))) filter (where v is not null) over () as doc from bb
