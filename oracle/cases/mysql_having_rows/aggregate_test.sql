select store, max(amt) as best, avg(amt) as mean, sum(amt) as total from sales group by store having max(amt) > 0
