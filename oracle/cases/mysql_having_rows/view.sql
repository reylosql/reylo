select store, max(amt) as best from shown group by store having count(amt) > 0
