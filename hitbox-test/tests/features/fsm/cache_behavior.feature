Feature: Cache FSM Behavior

  Background:
    Given upstream response delay is 100ms
    And request delay between concurrent requests is 10ms

  # =============================================================================
  # Cache Disabled
  # =============================================================================

  @fsm @disabled
  Scenario: Cache disabled - direct upstream call
    Given cache policy is "Disabled"
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And FSM states should be:
      | Initial      |
      | PollUpstream |
      | Response     |

  # =============================================================================
  # Request Non-Cacheable
  # =============================================================================

  @fsm @request-noncacheable
  Scenario: Non-cacheable request bypasses cache
    Given cache policy is "Enabled"
    And request is non-cacheable
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty
    And FSM states should be:
      | Initial                 |
      | CheckRequestCachePolicy |
      | PollUpstream            |
      | Response                |

  # =============================================================================
  # Rejected Cache Key
  # =============================================================================

  @fsm @key-rejected
  Scenario: Rejected cache key bypasses cache
    Given cache policy is "Enabled"
    And request is cacheable
    And key extractor rejects the key
    And cache is empty
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty
    And FSM states should be:
      | Initial                                              |
      | CheckRequestCachePolicy {cache.key_rejected = fixed} |
      | PollUpstream                                         |
      | Response                                             |

  @fsm @key-rejected
  Scenario: Rejected cache key does not read a cached value
    Given cache policy is "Enabled"
    And request is cacheable
    And key extractor rejects the key
    And cache contains fresh value 42
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 42

  # =============================================================================
  # Rejected Tags
  # =============================================================================

  @fsm @tag-rejected
  Scenario: Rejected request tags bypass the cache
    Given cache policy is "Enabled"
    And request is cacheable
    And request tag extractor rejects the tags
    And cache is empty
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty
    And FSM states should be:
      | Initial                                                   |
      | CheckRequestCachePolicy {cache.tag_rejected = fixed_tags} |
      | PollUpstream                                              |
      | Response                                                  |

  # Without its tags the read could not see that the entry was invalidated
  @fsm @tag-rejected
  Scenario: Rejected request tags do not read a cached value
    Given cache policy is "Enabled"
    And request is cacheable
    And request tag extractor rejects the tags
    And cache contains fresh value 42
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 42

  # Stored without its tags, the entry could not be invalidated by them
  @fsm @tag-rejected
  Scenario: Rejected response tags do not store the response
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And response tag extractor rejects the tags
    And cache is empty
    And concurrency control is disabled
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty

  # =============================================================================
  # Failed Predicates
  # =============================================================================

  @fsm @predicate-failed
  Scenario: Failed request predicate bypasses the cache
    Given cache policy is "Enabled"
    And request predicate fails
    And cache is empty
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty
    And FSM states should be:
      | Initial                                                            |
      | CheckRequestCachePolicy {cache.predicate_failed = fixed_predicate} |
      | PollUpstream                                                       |
      | Response                                                           |

  @fsm @predicate-failed
  Scenario: Failed request predicate does not read a cached value
    Given cache policy is "Enabled"
    And request predicate fails
    And cache contains fresh value 42
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 42

  # A response that a predicate cannot evaluate, such as an HTML error page under
  # a jq predicate, is served and not stored
  @fsm @predicate-failed
  Scenario: Failed response predicate does not store the response
    Given cache policy is "Enabled"
    And request is cacheable
    And response predicate fails
    And cache is empty
    And concurrency control is disabled
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty

  # =============================================================================
  # Upstream Errors
  # =============================================================================

  # A response that the error predicates match (or a 5xx, or a Rust `Err`) is an
  # upstream error: it is served and not stored
  @fsm @upstream-error
  Scenario: Upstream error is served and not stored
    Given cache policy is "Enabled"
    And request is cacheable
    And upstream response is an error
    And cache is empty
    And concurrency control is disabled
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty
    And FSM states should be:
      | Initial                                          |
      | CheckRequestCachePolicy                          |
      | PollCache {concurrency.decision = disabled}      |
      | PollUpstream                                     |
      | CheckResponseCachePolicy {upstream.error = true} |
      | Response                                         |

  # The response predicates do not run for an upstream error
  @fsm @upstream-error
  Scenario: Upstream error is not stored even when the response is cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And upstream response is an error
    And cache is empty
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty

  # An error predicate that cannot evaluate the response, such as a jq check on an
  # HTML error page, counts as an upstream error
  @fsm @upstream-error
  Scenario: Failed error predicate counts as an upstream error
    Given cache policy is "Enabled"
    And request is cacheable
    And error predicate fails
    And cache is empty
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty

  @fsm @upstream-error @stale
  Scenario: Revalidation that gets an upstream error keeps the stale entry
    Given cache policy is "Enabled"
    And stale policy is "Revalidate"
    And request is cacheable
    And upstream response is an error
    And cache contains stale value 200
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 200

  @fsm @stale
  Scenario: Revalidation that gets a cacheable response replaces the stale entry
    Given cache policy is "Enabled"
    And stale policy is "Revalidate"
    And request is cacheable
    And cache contains stale value 200
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100

  # =============================================================================
  # Cache Miss - No Dogpile Prevention
  # =============================================================================

  @fsm @miss @no-dogpile
  Scenario: Cache miss without dogpile prevention - response non-cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is non-cacheable
    And cache is empty
    And concurrency control is disabled
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty
    And FSM states should be:
      | Initial                                       |
      | CheckRequestCachePolicy                       |
      | PollCache {concurrency.decision = disabled}   |
      | PollUpstream                                  |
      | CheckResponseCachePolicy                      |
      | Response                                      |

  @fsm @miss @no-dogpile
  Scenario: Cache miss without dogpile prevention - response cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency control is disabled
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states should be:
      | Initial                                       |
      | CheckRequestCachePolicy                       |
      | PollCache {concurrency.decision = disabled}   |
      | PollUpstream                                  |
      | CheckResponseCachePolicy                      |
      | UpdateCache                                   |
      | Response                                      |

  # =============================================================================
  # Cache Miss - Dogpile Prevention: Proceed with Permit
  # =============================================================================

  @fsm @miss @dogpile @proceed
  Scenario: Cache miss with permit - response non-cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is non-cacheable
    And cache is empty
    And concurrency limit is 1
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should be empty
    And FSM states should be:
      | Initial                                      |
      | CheckRequestCachePolicy                      |
      | PollCache {concurrency.decision = proceed}   |
      | PollUpstream                                 |
      | CheckResponseCachePolicy                     |
      | Response                                     |

  @fsm @miss @dogpile @proceed
  Scenario: Cache miss with permit - response cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency limit is 1
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states should be:
      | Initial                                      |
      | CheckRequestCachePolicy                      |
      | PollCache {concurrency.decision = proceed}   |
      | PollUpstream                                 |
      | CheckResponseCachePolicy                     |
      | UpdateCache                                  |
      | Response                                     |

  # =============================================================================
  # Cache Miss - Dogpile Prevention: Await Broadcast OK
  # =============================================================================

  @fsm @miss @dogpile @await @broadcast-ok
  Scenario: Concurrent requests - waiter receives broadcast successfully
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency limit is 1
    When 3 requests are made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                   | Request 3                                   |
      | Initial                                      | Initial                                     | Initial                                     |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                     | CheckRequestCachePolicy                     |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = await}    | PollCache {concurrency.decision = await}    |
      | PollUpstream                                 | AwaitResponse                               | AwaitResponse                               |
      | CheckResponseCachePolicy                     | Response                                    | Response                                    |
      | UpdateCache                                  |                                             |                                             |
      | Response                                     |                                             |                                             |

  # =============================================================================
  # Cache Miss - Dogpile Prevention: Slow Cache Write
  # =============================================================================

  # The response is there after 200ms and stored after 450ms. Request 2 comes between,
  # request 3 comes later
  @fsm @miss @dogpile @await @slow-write
  Scenario: Request during the cache write gets the response that is being stored
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency limit is 1
    And upstream response delay is 200ms
    And cache write takes 250ms
    And request delay between concurrent requests is 300ms
    When 3 requests are made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                              | Request 3               |
      | Initial                                      | Initial                                | Initial                 |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                | CheckRequestCachePolicy |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = hit} | PollCache               |
      | PollUpstream                                 | PollCache                              | ConvertResponse         |
      | CheckResponseCachePolicy                     | ConvertResponse                        | Response                |
      | UpdateCache                                  | Response                               |                         |
      | Response                                     |                                        |                         |

  # The response of request 1 is stale at 250ms, and its write ends at 450ms
  @fsm @miss @dogpile @stale @slow-write
  Scenario: Request during the cache write revalidates a stale response
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And responses are stale after 50ms
    And stale policy is "Revalidate"
    And concurrency limit is 1
    And upstream response delay is 200ms
    And cache write takes 250ms
    And request delay between concurrent requests is 350ms
    When 2 requests are made with value 100
    Then upstream should be called 2 times
    And all responses should equal 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                  |
      | Initial                                      | Initial                                    |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                    |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = hit}     |
      | PollUpstream                                 | PollCache {concurrency.decision = proceed} |
      | CheckResponseCachePolicy                     | PollUpstream                               |
      | UpdateCache                                  | CheckResponseCachePolicy                   |
      | Response                                     | UpdateCache                                |
      |                                              | Response                                   |

  @fsm @miss @dogpile @expired @slow-write
  Scenario: Request during the cache write does not get an expired response
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And responses expire after 50ms
    And concurrency limit is 1
    And upstream response delay is 200ms
    And cache write takes 250ms
    And request delay between concurrent requests is 350ms
    When 2 requests are made with value 100
    Then upstream should be called 2 times
    And all responses should equal 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                  |
      | Initial                                      | Initial                                    |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                    |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = hit}     |
      | PollUpstream                                 | PollCache {concurrency.decision = proceed} |
      | CheckResponseCachePolicy                     | PollUpstream                               |
      | UpdateCache                                  | CheckResponseCachePolicy                   |
      | Response                                     | UpdateCache                                |
      |                                              | Response                                   |

  # =============================================================================
  # Cache Miss - Dogpile Prevention: Non-cacheable Response
  # =============================================================================

  @fsm @miss @dogpile @await @response-noncacheable
  Scenario: Concurrent requests with non-cacheable response - all hit upstream
    Given cache policy is "Enabled"
    And request is cacheable
    And response is non-cacheable
    And cache is empty
    And concurrency limit is 1
    When 3 requests are made with value 100
    Then upstream should be called 3 times
    And all responses should equal 100
    And cache should be empty
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                   | Request 3                                   |
      | Initial                                      | Initial                                     | Initial                                     |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                     | CheckRequestCachePolicy                     |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = await}    | PollCache {concurrency.decision = await}    |
      | PollUpstream                                 | AwaitResponse                               | AwaitResponse                               |
      | CheckResponseCachePolicy                     | PollUpstream                                | PollUpstream                                |
      | Response                                     | CheckResponseCachePolicy                    | CheckResponseCachePolicy                    |
      |                                              | Response                                    | Response                                    |

  # =============================================================================
  # Cache Miss - Dogpile Prevention: Cancelled Request
  # =============================================================================

  @fsm @miss @dogpile @await @cancelled
  Scenario: Waiter takes over from a cancelled request
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency limit is 1
    And upstream response delay is 300ms
    And request 1 is cancelled after 150ms
    When 2 requests are made with value 100
    Then 1 request should be cancelled
    And upstream should be called 2 times
    And all responses should equal 100
    And cache should contain value 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                      |
      | Initial                                      | Initial                                        |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                        |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = await}       |
      | PollUpstream                                 | AwaitResponse {concurrency.decision = proceed} |
      |                                              | PollUpstream                                   |
      |                                              | CheckResponseCachePolicy                       |
      |                                              | UpdateCache                                    |
      |                                              | Response                                       |

  # Any of the waiters can take over, so the states of each request are not fixed
  @fsm @miss @dogpile @await @cancelled
  Scenario: Only one waiter takes over from a cancelled request
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency limit is 1
    And upstream response delay is 300ms
    And request 1 is cancelled after 150ms
    When 4 requests are made with value 100
    Then 1 request should be cancelled
    And upstream should be called 2 times
    And all responses should equal 100
    And cache should contain value 100

  @fsm @miss @dogpile @await @cancelled
  Scenario: Waiter gets the response of the request that is not cancelled
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency limit is 2
    And upstream response delay is 300ms
    And request 1 is cancelled after 150ms
    When 3 requests are made with value 100
    Then 1 request should be cancelled
    And upstream should be called 2 times
    And all responses should equal 100
    And cache should contain value 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                    | Request 3                                   |
      | Initial                                      | Initial                                      | Initial                                     |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                     |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = await}    |
      | PollUpstream                                 | PollUpstream                                 | AwaitResponse                               |
      |                                              | CheckResponseCachePolicy                     | Response                                    |
      |                                              | UpdateCache                                  |                                             |
      |                                              | Response                                     |                                             |

  # =============================================================================
  # Cache Hit - Actual/Fresh
  # =============================================================================

  @fsm @hit @actual
  Scenario: Fresh cache hit returns cached response immediately
    Given cache policy is "Enabled"
    And request is cacheable
    And cache contains fresh value 200
    When 1 request is made with value 100
    Then upstream should be called 0 times
    And all responses should equal 200
    And cache status should be "Hit"
    And FSM states should be:
      | Initial                 |
      | CheckRequestCachePolicy |
      | PollCache               |
      | ConvertResponse         |
      | Response                |

  # =============================================================================
  # Cache Hit - Stale
  # =============================================================================

  @fsm @hit @stale
  Scenario: Stale cache hit returns cached response without revalidation
    Given cache policy is "Enabled"
    And request is cacheable
    And cache contains stale value 200
    When 1 request is made with value 100
    Then upstream should be called 0 times
    And all responses should equal 200
    And cache status should be "Stale"
    And FSM states should be:
      | Initial                 |
      | CheckRequestCachePolicy |
      | PollCache               |
      | HandleStale             |
      | Response                |

  # =============================================================================
  # Cache Hit - Stale With Revalidation, Dogpile Prevention: Await OK
  # =============================================================================

  @fsm @hit @stale @dogpile @await @broadcast-ok
  Scenario: Stale cache with concurrent revalidation via broadcast
    Given cache policy is "Enabled"
    And stale policy is "Revalidate"
    And request is cacheable
    And response is cacheable
    And cache contains stale value 200
    And concurrency limit is 1
    When 3 requests are made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                   | Request 3                                   |
      | Initial                                      | Initial                                     | Initial                                     |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                     | CheckRequestCachePolicy                     |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = await}    | PollCache {concurrency.decision = await}    |
      | PollUpstream                                 | AwaitResponse                               | AwaitResponse                               |
      | CheckResponseCachePolicy                     | Response                                    | Response                                    |
      | UpdateCache                                  |                                             |                                             |
      | Response                                     |                                             |                                             |

  # =============================================================================
  # Cache Hit - Expired, No Dogpile Prevention
  # =============================================================================

  @fsm @hit @expired @no-dogpile
  Scenario: Expired cache triggers upstream call - response non-cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is non-cacheable
    And cache contains expired value 200
    And concurrency control is disabled
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And FSM states should be:
      | Initial                                       |
      | CheckRequestCachePolicy                       |
      | PollCache {concurrency.decision = disabled}   |
      | PollUpstream                                  |
      | CheckResponseCachePolicy                      |
      | Response                                      |

  @fsm @hit @expired @no-dogpile
  Scenario: Expired cache triggers upstream call - response cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache contains expired value 200
    And concurrency control is disabled
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states should be:
      | Initial                                       |
      | CheckRequestCachePolicy                       |
      | PollCache {concurrency.decision = disabled}   |
      | PollUpstream                                  |
      | CheckResponseCachePolicy                      |
      | UpdateCache                                   |
      | Response                                      |

  # =============================================================================
  # Cache Hit - Expired, Dogpile Prevention: Proceed
  # =============================================================================

  @fsm @hit @expired @dogpile @proceed
  Scenario: Expired cache with permit - response non-cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is non-cacheable
    And cache contains expired value 200
    And concurrency limit is 1
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And FSM states should be:
      | Initial                                      |
      | CheckRequestCachePolicy                      |
      | PollCache {concurrency.decision = proceed}   |
      | PollUpstream                                 |
      | CheckResponseCachePolicy                     |
      | Response                                     |

  @fsm @hit @expired @dogpile @proceed
  Scenario: Expired cache with permit - response cacheable
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache contains expired value 200
    And concurrency limit is 1
    When 1 request is made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states should be:
      | Initial                                      |
      | CheckRequestCachePolicy                      |
      | PollCache {concurrency.decision = proceed}   |
      | PollUpstream                                 |
      | CheckResponseCachePolicy                     |
      | UpdateCache                                  |
      | Response                                     |

  # =============================================================================
  # Cache Hit - Expired, Dogpile Prevention: Await OK
  # =============================================================================

  @fsm @hit @expired @dogpile @await @broadcast-ok
  Scenario: Expired cache with concurrent revalidation via broadcast
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache contains expired value 200
    And concurrency limit is 1
    When 3 requests are made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                   | Request 3                                   |
      | Initial                                      | Initial                                     | Initial                                     |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                     | CheckRequestCachePolicy                     |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = await}    | PollCache {concurrency.decision = await}    |
      | PollUpstream                                 | AwaitResponse                               | AwaitResponse                               |
      | CheckResponseCachePolicy                     | Response                                    | Response                                    |
      | UpdateCache                                  |                                             |                                             |
      | Response                                     |                                             |                                             |

  # =============================================================================
  # Cache Hit - Expired, Dogpile Prevention: Cancelled Request
  # =============================================================================

  @fsm @hit @expired @dogpile @await @cancelled
  Scenario: Expired cache - waiter takes over from a cancelled request
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache contains expired value 50
    And concurrency limit is 1
    And upstream response delay is 300ms
    And request 1 is cancelled after 150ms
    When 2 requests are made with value 100
    Then 1 request should be cancelled
    And upstream should be called 2 times
    And all responses should equal 100
    And cache should contain value 100

  # =============================================================================
  # Cache Hit - Expired, Dogpile Prevention: Slow Cache Write
  # =============================================================================

  @fsm @hit @expired @dogpile @await @slow-write
  Scenario: Expired cache - request during the cache write gets the new response
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache contains expired value 50
    And concurrency limit is 1
    And upstream response delay is 200ms
    And cache write takes 250ms
    And request delay between concurrent requests is 300ms
    When 3 requests are made with value 100
    Then upstream should be called 1 time
    And all responses should equal 100
    And cache should contain value 100

  # =============================================================================
  # Concurrency Limit Variations
  # =============================================================================

  @fsm @dogpile @concurrency
  Scenario: Concurrency limit 3 allows parallel upstream calls
    Given cache policy is "Enabled"
    And request is cacheable
    And response is cacheable
    And cache is empty
    And concurrency limit is 3
    When 3 requests are made with value 100
    Then upstream should be called 3 times
    And all responses should equal 100
    And FSM states for each request should be:
      | Request 1                                    | Request 2                                    | Request 3                                    |
      | Initial                                      | Initial                                      | Initial                                      |
      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                      | CheckRequestCachePolicy                      |
      | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = proceed}   | PollCache {concurrency.decision = proceed}   |
      | PollUpstream                                 | PollUpstream                                 | PollUpstream                                 |
      | CheckResponseCachePolicy                     | CheckResponseCachePolicy                     | CheckResponseCachePolicy                     |
      | UpdateCache                                  | UpdateCache                                  | UpdateCache                                  |
      | Response                                     | Response                                     | Response                                     |
