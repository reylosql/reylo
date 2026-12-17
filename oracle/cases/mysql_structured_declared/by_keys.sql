select t.id from tasks t join :keys::rows(done bool not null, status enum('new', 'it''s done', 'gone') not null) as k on k.done = t.done and k.status = t.status
