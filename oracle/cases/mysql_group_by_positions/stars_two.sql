select p.*, 1 as fixed, o.* from positions p join other o on o.ref = p.id group by 2
