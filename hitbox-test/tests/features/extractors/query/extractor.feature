Feature: Request Query Cache Key Extractor

  Background:
    Given hitbox with policy
      ```yaml
      Enabled:
        ttl: 10s
      ```

  @extractor @query
  Scenario: Extract query parameter for cache key
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query: "page"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 1
      ```
    Then cache key exists
      ```
      page: "1"
      ```

  @extractor @query
  Scenario: Missing query parameter creates cache key without that part
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Method:
      - Query: "page"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      ```
    Then cache key exists
      ```
      method: "GET"
      ```

  @extractor @query
  Scenario: Multiple query parameters
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query: "page"
      - Query: "limit"
      - Query: "sort"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 2
      limit: 20
      sort: title
      ```
    Then cache key exists
      ```
      page: "2"
      limit: "20"
      sort: "title"
      ```

  @extractor @query @regex
  Scenario: Extract query parameter value with regex
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name: filter
          value: "^status:(.+)$"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      filter: status:active
      ```
    Then cache key exists
      ```
      filter: "active"
      ```

  @extractor @query @starts
  Scenario: Extract query parameters by prefix
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name:
            starts: utm_
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      utm_source: google
      utm_medium: cpc
      other_param: ignored
      ```
    Then cache key exists
      ```
      utm_medium: "cpc"
      utm_source: "google"
      ```

  @extractor @query @explicit-eq
  Scenario: Extract query parameter with explicit eq operation
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name:
            eq: session_id
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      session_id: abc123
      ```
    Then cache key exists
      ```
      session_id: "abc123"
      ```

  # A parameter that repeats is a list, with brackets (color[]=a&color[]=b)
  # or without them (color=a&color=b)
  @extractor @query @array
  Scenario: Extract query parameter with array values
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query: color
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books?color[]=red&color[]=blue&color[]=green
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    Then cache key exists
      | color | red   |
      | color | blue  |
      | color | green |

  @extractor @query @array
  Scenario: Extract a query parameter that repeats without brackets
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query: color
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books?color=red&color=blue
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    Then cache key exists
      | color | red  |
      | color | blue |

  @extractor @query @nested
  Scenario: Extract a nested query parameter by its full name
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query: "page[number]"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books?page[number]=2&page[size]=10
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    Then cache key exists
      | page[number] | 2 |

  # The route does not read the query, so the upstream answers 200 for each request.
  # A value is keyed as its bytes: `%FF` and `%FE` get different entries
  @extractor @query
  Scenario: A selected query value that is not UTF-8 is keyed as its bytes
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query: page
      ```
    When execute request
      ```hurl
      GET http://localhost/echo?page=%FF
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    When execute request
      ```hurl
      GET http://localhost/echo?page=%FE
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 2 records
    When execute request
      ```hurl
      GET http://localhost/echo?page=%FF
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"
    And cache has 2 records

  # Names are text: a prefix can select a name that is not UTF-8, which
  # rejects the key
  @extractor @query @key-rejected
  Scenario: A selected query name that is not UTF-8 is not cached
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name:
            starts: page
      ```
    When execute request
      ```hurl
      GET http://localhost/echo?page%FF=1
      ```
    Then response status is 200
    And cache has 0 records
    When execute request
      ```hurl
      GET http://localhost/echo?page=1
      ```
    Then response status is 200
    And cache has 1 records

  @extractor @query
  Scenario: A query parameter that is not selected and not UTF-8 does not block caching
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query: page
      ```
    When execute request
      ```hurl
      GET http://localhost/echo?page=1&x=%FF
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    Then cache key exists
      | page | 1 |
    When execute request
      ```hurl
      GET http://localhost/echo?page=1&x=%FE
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"
    And cache has 1 records

  @extractor @query @hash
  Scenario: Extract query parameter with hash transform
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name: token
          transforms: [hash]
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      token: secret-token-value
      ```
    Then cache key exists
      | token | e578add6b8420b292631d534db97f1b661de8bcbceb4adf077d6f6ffd707072b |

  @extractor @query @transforms
  Scenario: Extract query parameter with transform chain
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name: email
          transforms: [lowercase, hash]
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      email: User@Example.COM
      ```
    Then cache key exists
      | email | b4c9a289323b21a01c3e940f150eb9b8c542587f1abfd8f0e1cc1ffc5e475514 |

  @extractor @query @transforms
  Scenario: Extract query parameter with lowercase transform
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name: status
          transforms: [lowercase]
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      status: ACTIVE
      ```
    Then cache key exists
      | status | active |

  @extractor @query @transforms
  Scenario: Extract query parameter with uppercase transform
    Given request predicates
      ```yaml
      - Method: GET
      ```
    And key extractors
      ```yaml
      - Query:
          name: code
          transforms: [uppercase]
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      code: abc123
      ```
    Then cache key exists
      | code | ABC123 |
