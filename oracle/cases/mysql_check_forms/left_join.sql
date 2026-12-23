select p.published_at from orgs o left join posts p on p.org_id = o.id and p.status = 'published'
