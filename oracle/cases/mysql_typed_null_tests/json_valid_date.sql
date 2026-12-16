select p.id, p.at from posts p where json_valid(p.at) = 0
