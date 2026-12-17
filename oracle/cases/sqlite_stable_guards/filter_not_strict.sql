select json_group_array(v) filter (where v is not null or g > 0) as doc from bb
