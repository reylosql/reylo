select t.post_id from tags t where (t.post_id, t.tag) = (select p.id, p.title from posts p where p.id = t.post_id)
