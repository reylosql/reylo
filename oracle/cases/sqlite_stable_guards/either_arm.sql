select json_group_array(b.v) as doc from bflip b where b.v = 1 or b.v > 1
