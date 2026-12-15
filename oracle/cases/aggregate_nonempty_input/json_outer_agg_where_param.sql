select json_build_object('n', count(*), 'top', (select max(v.x))) as j from (values (1), (2)) v (x) where v.x > :min::int
