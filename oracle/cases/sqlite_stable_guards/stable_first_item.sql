select json_group_array(x.f) as doc from (select g, json_group_array(v) ->> '$[0]' as f from bb group by g) x where x.f is not null
