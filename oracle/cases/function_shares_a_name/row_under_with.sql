with crews as (select * from crews) select l.v from crews c cross join lateral row_text.todos(c.id) l
