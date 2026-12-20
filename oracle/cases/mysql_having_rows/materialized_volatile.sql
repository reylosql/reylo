select max(s.v) as best from (select if(rand() < 0.5, qty, null) as v from sales limit 100) s having count(s.v) > 0
