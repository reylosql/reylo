select id, tags -> '$[0]' as first_tag, tags ->> '$[last]' as last_tag, json_extract(tags, '$[last-1]') as before_it, maybe -> '$[0]' as itself from lists
