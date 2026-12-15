select p.*, 1 as fixed, q.* from positions p join positions q on q.id = p.id group by 2
