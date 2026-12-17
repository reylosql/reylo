select max(s.v) as best from (select all if(rand() < 0.5, qty, null) as v from sales) s having count(s.v) > 0
