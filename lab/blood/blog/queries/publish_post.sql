update posts set status = 'published', published_at = now()
where id = :id
