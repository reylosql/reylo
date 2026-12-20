with t as (select sum(id) as s, array_agg(id) as ids from customers having count(*) > 0), f as (select max(x) as m from (values (1)) v (x) where x > 5) select t.s, t.ids, f.m from t, f
