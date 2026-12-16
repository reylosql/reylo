select store, max(v.amt) as best from (select store, amt from uncertain) v group by store having count(v.amt) > 0
