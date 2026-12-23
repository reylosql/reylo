select doc['data'][0]['kind'] as kind, doc['grid'][-1][0] as cell, doc['pair']['1'] as count, (doc -> 'data')[0]['id'] as id, tags[1] as tag, tags[1:1] as some_tags from docs
