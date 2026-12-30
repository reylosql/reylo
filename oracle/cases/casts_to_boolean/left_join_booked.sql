select r.id, o.id as other from rooms r left join rooms o on o.id = r.id + 1 where not o.booked
