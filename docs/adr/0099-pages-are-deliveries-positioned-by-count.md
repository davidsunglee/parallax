# Pages are deliveries positioned by a count

A caller may read one bounded page of an Object Query's result and reach any
other page later by saying how many roots precede it. The page is a third Read
Delivery beside the whole result and the stream (`m-read-delivery` *Paged
delivery*): it is the `[offset, offset + size)` slice of the Continuation Order
the delivery derives, within any declared `limit`, published atomically with
whether a root follows it. Nothing it returns lets a caller resume it; how a
delivery continues stays private.

An HTTP API keeps nothing between requests, and a person at a screen picks a
page size and jumps to a numbered page, so the position must survive the
process that computed the previous page and must not depend on the page size. A
root count does both. It needs a total order to count in, and the Object Query's
own Sort Keys are exactly as authored and may leave roots unordered, so the
count belongs to the delivery, which already derives a total order for
streaming.

`offset` as an Object Query clause was rejected: an offset over a partial order
means nothing, and the query would gain a clause whose meaning depended on a
delivery's order. A continuation the caller can hold was deferred to a later
decision; keeping it out of this one is what lets the page result carry
`has_next` as its own fact, so exhaustion is never read off a missing
continuation. A pin held across pages was rejected because an attempt with an
earlier Transaction Instant can commit later, so the agreement it promised
could not hold, and because it would turn a Latest query into a finite one
without saying so. A page number was rejected because it loses the caller's
place when the size changes. Refusing a tie, as a stream does, was rejected: a
page has no seek a tie could break, and refusing would withhold readable roots.
Refusing `limit` on a page was rejected because a query a stream accepts would
fail on a page.

A page asks for one root more than it delivers, and that lookahead root decides
`has_next` and is then dropped before anything below the root statement sees
it. A declared `limit` caps the lookahead, and a page starting at or past it
issues no statement while keeping every obligation a read has. The page's size
and offset are binds, so one cached plan serves every page of a query. A locking
page selects its window unlocked and joins back to lock only that window,
because both databases lock what a locking read scans, including the rows
`OFFSET` skips.

The cost is the one offset paging always has: database work grows with the
offset, and rows inserted or deleted before the offset shift every later page.
A caller needing a stable walk keeps a stream, or the keyset filter the reading
guide teaches.
