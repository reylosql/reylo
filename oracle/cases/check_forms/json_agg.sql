select o.id, (select json_agg(json_build_object('at', p.published_at)) from posts p where p.org_id = o.id and p.status = 'published') as posts from orgs o
