select ta.name from tb x cross apply (select x.name, x.kind) ta (name, kind) where ta.kind = 'service'
