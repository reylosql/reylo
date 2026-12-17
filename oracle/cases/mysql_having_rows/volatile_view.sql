select store, max(amt) as best from uncertain group by store having count(amt) > 0
