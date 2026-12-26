select s.name, f.cents from trips t join stops s on (s.city, s.n) = (t.city, t.stop) join fares f on f.city = t.city join teams2 using (id) where t.id = 1
