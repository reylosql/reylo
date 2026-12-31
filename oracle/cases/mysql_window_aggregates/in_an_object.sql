-- A window's aggregate is no aggregate of the query, so a query of no rows returns none, and each value beside one is what it is alone.
select json_object('id', id, 'title', title, 'note', note, 'kept', coalesce(score, 0), 'total', count(*) over (), 'last', max(id) over ()) as doc from posts
