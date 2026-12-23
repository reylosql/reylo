select m.id from teams t join members m on m.id = 1 right join teams u on u.id = t.id and u.id = 1 group by m.id
