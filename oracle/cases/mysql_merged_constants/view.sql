select u.id, l.user_id, l.label from users u left join labelled l on l.user_id = u.id where l.label is not null
