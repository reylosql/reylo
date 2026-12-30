select to_json(tags) as a, to_json(max(id)) as m from things group by rollup (tags)
