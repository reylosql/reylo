select store, max(if(rand() < 0.5, amt, null)) as best from sales group by store having count(if(rand() < 0.5, amt, null)) > 0
