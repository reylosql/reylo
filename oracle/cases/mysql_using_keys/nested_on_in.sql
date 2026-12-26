select s.name, x.x from trips t join stops s on s.city = t.city and s.n in (3) join teams2 x using (id) where t.id = 1
