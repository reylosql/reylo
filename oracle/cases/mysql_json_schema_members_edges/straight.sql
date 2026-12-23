select t.doc->>'$.kind' as k from nodoc n straight_join t on t.id = n.id
