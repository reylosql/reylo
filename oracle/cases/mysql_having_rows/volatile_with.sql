with s as (select if(rand() < 0.5, qty, null) as v from sales) select max(v) as best from s having count(v) > 0
