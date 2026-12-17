select json(jsonb_group_array(v) filter (where not (v is null))) as doc from bb
