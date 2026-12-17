select json_group_array(x.m) as doc from (select g, max(v) as m from bb group by g) x where x.m is not null
