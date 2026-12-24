select json_group_array(x.a) as doc, count(*) as n from v3 x where x.a is not null
