update orgs set status = 'gone' where status = 'live' returning status, coalesce(status, 'x') as s
