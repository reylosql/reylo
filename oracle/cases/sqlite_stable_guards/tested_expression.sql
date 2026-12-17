select json_group_array(b.v + 1) as doc from bflip b where b.v + 1 is not null
