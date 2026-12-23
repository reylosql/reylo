select p.published_at, o.name from posts p join orgs o on o.id = p.org_id where p.status = 'published'
