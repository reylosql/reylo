select m.id from teams t join members m on m.id = 1 right join levels u on u.id = t.id group by m.id
