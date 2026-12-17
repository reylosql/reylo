select json_group_array(v) filter (where v = 1 or v = 2) as doc from bb
