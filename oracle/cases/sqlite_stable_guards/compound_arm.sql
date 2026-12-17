select json_group_array(b.v) as doc from (select v from bb union all select case when random() < 0 then id end from bb) b where b.v is not null
