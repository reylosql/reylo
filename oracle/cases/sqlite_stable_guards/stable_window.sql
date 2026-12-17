select json_group_array(x.p) as doc from (select lag(v) over (order by id) as p from bb) x where x.p is not null
