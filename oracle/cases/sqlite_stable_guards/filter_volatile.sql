select json_group_array(b.v) filter (where b.v is not null) as doc from bflip b
