select json_group_object(cast(id as text), v) filter (where v > 0) as doc from bb
