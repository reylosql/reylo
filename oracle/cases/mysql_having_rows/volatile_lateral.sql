select max(x.m) as best from (select if(rand() < 0.5, qty, null) as v from sales) s join lateral (select s.v as m from stores where id = 1) x on true having count(x.m) > 0
