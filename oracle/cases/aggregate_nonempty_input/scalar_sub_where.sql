select (select sum(x) from (values (1), (2)) v (x) where x > 5) as s, array(select sum(x) from (values (1)) v (x) where x > 5) as a
