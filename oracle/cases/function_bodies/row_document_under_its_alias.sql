select c.id, d.doc from comments c cross join lateral comment_docs(c.post_id) d
