select json_group_array(b.v) as doc from (select id, v + 0 as v from bflip) b where b.v > 0
