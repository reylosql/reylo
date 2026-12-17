select store, max(amt) as best from sales group by store having count(amt) > 0 || 'x'
