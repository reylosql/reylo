select json_group_array(b.v) as doc from (select id, v + 1 as v from (select * from bview)) b where b.v is not null
