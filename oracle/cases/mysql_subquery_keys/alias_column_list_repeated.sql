select u.name from (select s.title as id, e.author_id as id from posts s join posts e on e.id = s.author_id where s.id = 1) as d(a, b) join users u on u.id = d.b
