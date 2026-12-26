insert into orgs (id, status, live) output 'made' as did, inserted.live values (:id, 'live', 1)
