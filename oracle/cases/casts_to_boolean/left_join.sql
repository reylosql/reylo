select r.id, o.id as other, o.light from rooms r left join rooms o on o.id = r.id + 5 where not o.light
