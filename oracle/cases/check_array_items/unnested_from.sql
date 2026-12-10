select t.tag, s.score, o.other from posts p, unnest(p.tags) t(tag), unnest(p.scores) s(score), unnest(p.other) o(other)
