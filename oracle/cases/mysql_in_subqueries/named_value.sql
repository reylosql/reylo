select value in (select author_id from posts) as a, props.value not in (select editor_id from posts) as b from props
