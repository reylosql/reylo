select json_group_array(distinct v) filter (where v is not null) as doc from bb
