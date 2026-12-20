select k.done, k.status, k.tags from :keys::rows(done bool not null, status enum('new', 'it''s done', 'gone') not null, tags set('a', 'b')) as k
