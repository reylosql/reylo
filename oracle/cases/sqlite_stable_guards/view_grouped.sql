select json_group_array(b.v) as doc from bflip b where b.v is not null group by b.g
