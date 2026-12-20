select p.id, p.score from posts p where second(p.score) is not null
