select array_to_json(array(select s.* from (select p.title from posts p) s)) as titles
