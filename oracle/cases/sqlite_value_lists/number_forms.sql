select vote, big, one, kind, coalesce(kind, 'none') as named from votes where id > 0
