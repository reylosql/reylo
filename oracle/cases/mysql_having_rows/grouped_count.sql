select store, sum(amt) as total, min(amt) as lo, max(amt) as hi, avg(amt) as mean from sales group by store having count(amt) > 0
