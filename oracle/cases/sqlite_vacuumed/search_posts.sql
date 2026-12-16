select p.id, p.title from posts_index join posts p on p.id = posts_index.rowid where posts_index match :q
