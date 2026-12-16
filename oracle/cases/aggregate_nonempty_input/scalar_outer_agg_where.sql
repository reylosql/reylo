select (select sum(v.x)) as s, array(select max(v.x)) as a from (values (1)) v (x) where v.x > 5
