select (select json_agg(x) from (values (1), (2)) v (x)) as j, (select sum(x) from (values (1), (2)) v (x)) as s
