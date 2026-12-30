---
updated: 2026-12-29
---

# Intelligent routing settings v2

The following Draft 2020-12 schema defines the complete v2 settings shape proposed by the [design](2026-12-29-intelligent-routing-design.md). The runtime must also enforce reference integrity, credential-safe names, known transport/provider pairs, model capabilities, legacy validation, reserve bounds where the minimum cannot exceed the maximum, and unique route targets. Those checks depend on relationships between fields or current account information.

The file is versioned independently of the status and explain contracts. Object keys cannot be repeated. Unknown keys fail validation with their path. Only legacy nullable fields accept `null`. Omit a new override to inherit it. All `percent` values use percentage points of total window allowance. The `other` reserve is the rule for an unlisted window kind if that window supplies a valid percentage. It never combines unrelated buckets. The implementation should publish the schema alongside the settings docs and use fixtures to check parity with the Rust validator.

## Example

The two connections use Meridian with distinct pinned Claude and ChatGPT accounts. Smart inherits Mixed's Pace allowance and the profile's 12% Claude five-hour floor. Genius changes only the Claude weekly rule. Efficient uses the ChatGPT seat first, then moves after confirmed exhaustion. The example uses unprefixed route IDs. The wizard can attach the policy to existing prefixed IDs without renaming them.

```json
{
  "version": 2,
  "mode": "intelligent",
  "provider_policies": {
    "claude": {
      "reserves": {
        "weekly": {
          "kind": "per_day_remaining",
          "percent_per_day": 10
        },
        "five_hour": {
          "kind": "fixed",
          "percent": 10
        }
      }
    },
    "chatgpt": {
      "unknown_quota": "allow"
    }
  },
  "connections": {
    "claude-work": {
      "provider": "meridian",
      "model_provider": "claude",
      "profile": "work-claude"
    },
    "gpt-seat": {
      "provider": "meridian",
      "model_provider": "chatgpt",
      "profile": "work-gpt"
    }
  },
  "routing_profiles": {
    "mixed": {
      "preset": "pace_allowance",
      "provider_overrides": {
        "claude": {
          "reserves": {
            "five_hour": {
              "kind": "fixed",
              "percent": 12
            }
          }
        }
      }
    }
  },
  "routes": {
    "genius": {
      "routing_profile": "mixed",
      "provider_overrides": {
        "claude": {
          "reserves": {
            "weekly": {
              "kind": "per_day_remaining",
              "percent_per_day": 5
            }
          }
        }
      },
      "targets": [
        {
          "connection": "claude-work",
          "model": "claude-opus-5-5",
          "effort": "high"
        },
        {
          "connection": "gpt-seat",
          "model": "gpt-6.3-astra",
          "effort": "medium"
        }
      ]
    },
    "smart": {
      "routing_profile": "mixed",
      "targets": [
        {
          "connection": "claude-work",
          "model": "claude-opus-5-5",
          "effort": "medium"
        },
        {
          "connection": "gpt-seat",
          "model": "gpt-6.2-sol",
          "effort": "high"
        }
      ]
    },
    "responsive": {
      "routing_profile": "mixed",
      "targets": [
        {
          "connection": "claude-work",
          "model": "claude-sonnet-5-5",
          "effort": "medium"
        },
        {
          "connection": "gpt-seat",
          "model": "gpt-6.2-sol",
          "effort": "medium"
        }
      ]
    },
    "efficient": {
      "routing_profile": "mixed",
      "preset": "exhaust_in_order",
      "targets": [
        {
          "connection": "gpt-seat",
          "model": "gpt-6.1-terra"
        },
        {
          "connection": "claude-work",
          "model": "claude-haiku-5-5"
        }
      ]
    }
  }
}
```

## Schema

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "type": "object",
  "required": [
    "version"
  ],
  "additionalProperties": false,
  "properties": {
    "version": {
      "const": 2
    },
    "mode": {
      "$ref": "#/$defs/mode"
    },
    "provider_policies": {
      "type": "object",
      "propertyNames": {
        "$ref": "#/$defs/modelProvider"
      },
      "additionalProperties": {
        "$ref": "#/$defs/allowancePolicy"
      }
    },
    "connections": {
      "type": "object",
      "propertyNames": {
        "$ref": "#/$defs/id"
      },
      "additionalProperties": {
        "$ref": "#/$defs/connection"
      }
    },
    "routing_profiles": {
      "type": "object",
      "propertyNames": {
        "$ref": "#/$defs/id"
      },
      "additionalProperties": {
        "$ref": "#/$defs/profile"
      }
    },
    "routes": {
      "type": "object",
      "propertyNames": {
        "$ref": "#/$defs/id"
      },
      "additionalProperties": {
        "$ref": "#/$defs/route"
      }
    }
  },
  "$defs": {
    "id": {
      "type": "string",
      "pattern": "^[A-Za-z0-9._-]{1,128}$"
    },
    "mode": {
      "enum": [
        "default",
        "pinned",
        "intelligent",
        "saving",
        "spread"
      ]
    },
    "percent": {
      "type": "number",
      "minimum": 0,
      "maximum": 100
    },
    "modelProvider": {
      "enum": [
        "claude",
        "chatgpt",
        "ollama-cloud",
        "opencode-go",
        "openrouter"
      ]
    },
    "preset": {
      "enum": [
        "balanced",
        "pace_allowance",
        "exhaust_in_order"
      ]
    },
    "uncertainty": {
      "enum": [
        "allow",
        "fallback_only",
        "exclude"
      ]
    },
    "reserve": {
      "oneOf": [
        {
          "type": "object",
          "required": [
            "kind",
            "percent"
          ],
          "additionalProperties": false,
          "properties": {
            "kind": {
              "const": "fixed"
            },
            "percent": {
              "$ref": "#/$defs/percent"
            }
          }
        },
        {
          "type": "object",
          "required": [
            "kind",
            "percent_per_day"
          ],
          "additionalProperties": false,
          "properties": {
            "kind": {
              "const": "per_day_remaining"
            },
            "percent_per_day": {
              "$ref": "#/$defs/percent"
            },
            "min_percent": {
              "$ref": "#/$defs/percent"
            },
            "max_percent": {
              "$ref": "#/$defs/percent"
            }
          }
        }
      ]
    },
    "allowancePolicy": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "reserves": {
          "type": "object",
          "propertyNames": {
            "enum": [
              "five_hour",
              "weekly",
              "weekly_family",
              "monthly",
              "budget",
              "other"
            ]
          },
          "additionalProperties": {
            "$ref": "#/$defs/reserve"
          }
        },
        "unknown_quota": {
          "$ref": "#/$defs/uncertainty"
        },
        "stale_quota": {
          "$ref": "#/$defs/uncertainty"
        }
      }
    },
    "selection": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "strategy": {
          "enum": [
            "quota_ranked",
            "ordered"
          ]
        },
        "reserve_behavior": {
          "enum": [
            "soft",
            "protect",
            "ignore"
          ]
        },
        "switch_on": {
          "type": "array",
          "uniqueItems": true,
          "items": {
            "enum": [
              "confirmed_exhaustion",
              "rate_limited",
              "retryable_outage"
            ]
          }
        }
      }
    },
    "connection": {
      "type": "object",
      "required": [
        "provider"
      ],
      "additionalProperties": false,
      "properties": {
        "provider": {
          "enum": [
            "meridian",
            "chatgpt",
            "ollama-cloud",
            "opencode-go",
            "openrouter"
          ]
        },
        "model_provider": {
          "$ref": "#/$defs/modelProvider"
        },
        "key_env": {
          "anyOf": [
            {
              "type": "string",
              "pattern": "^[A-Za-z_][A-Za-z0-9_]*$"
            },
            {
              "type": "null"
            }
          ]
        },
        "quota_group": {
          "anyOf": [
            {
              "$ref": "#/$defs/id"
            },
            {
              "type": "null"
            }
          ]
        },
        "allow_paid": {
          "type": "boolean"
        },
        "included_only_confirmed": {
          "type": "boolean"
        },
        "profile": {
          "anyOf": [
            {
              "$ref": "#/$defs/id"
            },
            {
              "type": "null"
            }
          ]
        },
        "monthly_budget_usd": {
          "anyOf": [
            {
              "type": "number",
              "exclusiveMinimum": 0
            },
            {
              "type": "null"
            }
          ]
        },
        "quota_policy": {
          "$ref": "#/$defs/allowancePolicy"
        }
      }
    },
    "profile": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "preset": {
          "$ref": "#/$defs/preset"
        },
        "selection": {
          "$ref": "#/$defs/selection"
        },
        "provider_overrides": {
          "type": "object",
          "propertyNames": {
            "$ref": "#/$defs/modelProvider"
          },
          "additionalProperties": {
            "$ref": "#/$defs/allowancePolicy"
          }
        },
        "connection_overrides": {
          "type": "object",
          "propertyNames": {
            "$ref": "#/$defs/id"
          },
          "additionalProperties": {
            "$ref": "#/$defs/allowancePolicy"
          }
        }
      }
    },
    "target": {
      "type": "object",
      "required": [
        "connection",
        "model"
      ],
      "additionalProperties": false,
      "properties": {
        "connection": {
          "$ref": "#/$defs/id"
        },
        "model": {
          "type": "string",
          "pattern": "^[!-~]{1,256}$"
        },
        "effort": {
          "anyOf": [
            {
              "type": "string",
              "pattern": "^[!-~]+$"
            },
            {
              "type": "null"
            }
          ]
        },
        "weight": {
          "type": "integer",
          "minimum": 1,
          "maximum": 100
        },
        "reserve": {
          "anyOf": [
            {
              "$ref": "#/$defs/percent"
            },
            {
              "type": "null"
            }
          ]
        }
      }
    },
    "estimates": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "five_hour": {
          "$ref": "#/$defs/percent"
        },
        "weekly": {
          "$ref": "#/$defs/percent"
        },
        "monthly": {
          "$ref": "#/$defs/percent"
        },
        "budget": {
          "$ref": "#/$defs/percent"
        },
        "intelligent_reserve": {
          "$ref": "#/$defs/percent"
        },
        "saving_reserve": {
          "$ref": "#/$defs/percent"
        },
        "other": {
          "anyOf": [
            {
              "$ref": "#/$defs/percent"
            },
            {
              "type": "null"
            }
          ]
        }
      }
    },
    "route": {
      "type": "object",
      "required": [
        "targets"
      ],
      "additionalProperties": false,
      "properties": {
        "targets": {
          "type": "array",
          "items": {
            "$ref": "#/$defs/target"
          }
        },
        "saving": {
          "anyOf": [
            {
              "type": "array",
              "minItems": 1,
              "items": {
                "$ref": "#/$defs/target"
              }
            },
            {
              "type": "null"
            }
          ]
        },
        "mode": {
          "anyOf": [
            {
              "$ref": "#/$defs/mode"
            },
            {
              "type": "null"
            }
          ]
        },
        "policy": {
          "$ref": "#/$defs/estimates"
        },
        "allow_paid": {
          "type": "boolean"
        },
        "routing_profile": {
          "$ref": "#/$defs/id"
        },
        "preset": {
          "$ref": "#/$defs/preset"
        },
        "selection": {
          "$ref": "#/$defs/selection"
        },
        "provider_overrides": {
          "type": "object",
          "propertyNames": {
            "$ref": "#/$defs/modelProvider"
          },
          "additionalProperties": {
            "$ref": "#/$defs/allowancePolicy"
          }
        },
        "connection_overrides": {
          "type": "object",
          "propertyNames": {
            "$ref": "#/$defs/id"
          },
          "additionalProperties": {
            "$ref": "#/$defs/allowancePolicy"
          }
        }
      }
    }
  }
}
```
