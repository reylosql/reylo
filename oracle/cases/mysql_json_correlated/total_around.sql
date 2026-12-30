-- What a lone aggregate stands beside is the outer query's, NULL or not.
select p.id, (select json_object('name', p.first_name, 'left', p.deleted_at, 'comments', count(*), 'last', max(c.created_at)) from comment c where c.author_id = p.id) as doc from person p
