select id in (select author_id from posts where title = ?) as a from people
