select max(d.m) as best from (select (select x.v) as m from (select if(rand() < 0.5, qty, null) as v from sales) x) d having count(d.m) > 0
