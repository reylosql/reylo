select t.id from teams t right join levels u on u.id = t.id join members m on t.id = 1 group by t.id
